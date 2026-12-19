//! Generate typed UniFFI stores and observers from ordinary Rust functions.
#![forbid(unsafe_code)]

mod args;
mod command;
mod paging;
use args::Args;
use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::{
    Error, FnArg, GenericArgument, ItemFn, PathArguments, ReturnType, Type, parse_macro_input,
};

/// Annotate a free function with `#[query(Search)]` to generate SearchStore,
/// Search, SearchSnapshot, SearchPayload and SearchPhase. The function accepts
/// one owned key and returns Result<Value, Error>. Use a record for composite keys.
#[proc_macro_attribute]
pub fn query(attr: TokenStream, item: TokenStream) -> TokenStream {
    let args = parse_macro_input!(attr as Args);
    let function = parse_macro_input!(item as ItemFn);
    expand(args, function)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

fn expand(args: Args, function: ItemFn) -> syn::Result<Tokens> {
    let store = format_ident!("{}Store", args.name);
    let (api, constructor) = crate::args::reader(&function, args.block_on.as_ref(), &store)?;
    let name = args.name;
    if args.paging_options {
        return Err(Error::new(
            name.span(),
            "paging options require infinite_query",
        ));
    }
    let registration = args::registration(&args.reads, args.item.as_ref());
    let (key, value, error) = signature(&api)?;

    let reads = &args.reads;
    let wake = format_ident!("{name}Wake");
    let signal = crate::args::signal(
        &store,
        &wake,
        args.keep_previous.unwrap_or(false),
        args.debounce_ms,
        args.loading_delay_ms,
    );
    let snapshot = format_ident!("{name}Snapshot");
    let phase = format_ident!("{name}Phase");
    let payload = format_ident!("{name}Payload");
    let shared =
        quote!(::std::sync::Arc<::std::sync::Mutex<::whit_query::Store<#key, #value, #error>>>);
    Ok(quote! {
        #function
        #signal
        #constructor
        impl ::whit_query::changes::Reads for #store {
            fn reads()->Vec<::std::any::TypeId>{vec![#(::std::any::TypeId::of::<#reads>()),*]}
        }

        #[derive(::uniffi::Object)]
        pub struct #store {
            signal: ::std::sync::Mutex<Option<::std::sync::Arc<dyn #wake>>>,
            scheduler: ::std::sync::Mutex<::std::sync::Arc<::whit_query::scheduler::Scheduler>>,
            connection: ::std::sync::Mutex<Option<::whit_query::changes::Registration>>,
            inner: #shared,
            reader: ::std::sync::Arc<
                dyn Fn(#key) -> ::std::result::Result<#value, #error>
                    + Send
                    + Sync,
            >,
        }

        impl #store {
            #registration
            /// Inject an account-specific reader or a test double from Rust.
            pub fn with_reader(
                idle_limit: u32,
                reader: impl Fn(#key) -> ::std::result::Result<#value, #error>
                + Send
                + Sync
                + 'static,
            ) -> ::std::sync::Arc<Self> {
                ::std::sync::Arc::new(Self {
                    inner: ::std::sync::Arc::new(::std::sync::Mutex::new(::whit_query::Store::new(
                        idle_limit as usize,
                    ))),
                    signal: ::std::sync::Mutex::new(None),
                    scheduler:Default::default(),connection: ::std::sync::Mutex::new(None),
                    reader: ::std::sync::Arc::new(reader),
                })
            }
        }

        #[derive(::uniffi::Object)]
        pub struct #name {
            inner: #shared,
            id: ::whit_query::Observer,
        }

        #[derive(::uniffi::Enum)]
        pub enum #payload {
            Missing,
            Unchanged,
            Updated { value: #value },
        }

        #[derive(::uniffi::Enum)]
        pub enum #phase {
            Waiting,
            Queued,
            Fetching,
            Idle,
        }

        #[derive(::uniffi::Record)]
        pub struct #snapshot {
            pub revision: Option<u64>,
            pub payload: #payload,
            pub previous: bool, pub reader_panicked: bool,
            pub phase: #phase,
            pub error: Option<#error>,
        }

        #[::uniffi::export]
        impl #store {
            pub fn observe(
                &self,
                key: #key,
                debounce_ms: u32,
                keep_previous: bool,
            ) -> ::std::sync::Arc<#name> {
                let options = ::whit_query::Options {
                    debounce: ::std::time::Duration::from_millis(debounce_ms.into()),
                    keep_previous,
                };
                let id = self
                    .inner
                    .lock()
                    .unwrap()
                    .observe(key, options, ::std::time::Instant::now());
                ::std::sync::Arc::new(#name {
                    inner: self.inner.clone(),
                    id,
                })
            }
            pub fn prefetch(&self, key: #key) -> bool {
                self.inner
                    .lock()
                    .unwrap()
                    .prefetch(key, ::std::time::Instant::now())
            }
            pub fn cancel_prefetch(&self, key: #key) -> bool {
                self.inner.lock().unwrap().cancel_prefetch(&key)
            }
            pub fn set_paused(&self, paused: bool) {
                self.inner.lock().unwrap().set_paused(paused);
            }
            pub fn discard(&self) {self.inner.lock().unwrap().discard(::std::time::Instant::now());}
            pub fn refresh(&self) {
                self.inner
                    .lock()
                    .unwrap()
                    .invalidate(|_| true, ::std::time::Instant::now());
            }
            pub fn invalidate(&self, key: #key) {
                self.inner
                    .lock()
                    .unwrap()
                    .invalidate(|k| k == &key, ::std::time::Instant::now());
            }
            pub fn observer_count(&self) -> u64 {
                self.inner.lock().unwrap().observer_count() as u64
            }
            pub fn last_read_us(&self) -> Option<u64> {
                self.inner.lock().unwrap().last_read.map(|d| d.as_micros().min(u64::MAX as u128) as u64)
            }
            pub fn run_one(&self) -> bool {
                let scheduler=self.scheduler.lock().unwrap().clone();
                let Some(_permit)=scheduler.acquire(||self.inner.lock().unwrap().ready_priority(::std::time::Instant::now())) else{return false;};
                let job = self
                    .inner
                    .lock()
                    .unwrap()
                    .take_ready(::std::time::Instant::now());
                let Some(job) = job else {
                    return false;
                };
                // Do not hold the store lock across user code.
                let scope = ::whit_query::changes::ReadScope::for_store::<Self>(
                    self.connection.lock().unwrap().as_ref(), job.cancellation(),
                );
                let outcome = ::std::panic::catch_unwind(::std::panic::AssertUnwindSafe(||
                    ::whit_query::__private::run(stringify!(#store), || {
                        scope.run(|| (self.reader)(job.key().clone()))
                    }, |result| (
                        ::whit_query::__private::reader_outcome(&job, result),
                        None,
                    ))
                ));
                let mut inner = self.inner.lock().unwrap();
                match outcome {
                    Ok(result) => { inner.complete(job,result); }
                    Err(_) => inner.reader_panicked(job),
                }
                true
            }
            pub fn wake_after_ms(&self) -> Option<u64> {
                self.inner.lock().unwrap().next_deadline().map(|deadline| {
                    deadline
                        .saturating_duration_since(::std::time::Instant::now())
                        .as_nanos()
                        .div_ceil(1_000_000) as u64
                })
            }
            pub fn take_changed(&self) -> Vec<u64> {
                self.scheduler.lock().unwrap().clone().demand_changed();
                self.inner
                    .lock()
                    .unwrap()
                    .take_changed()
                    .into_iter()
                    .map(::whit_query::Observer::token)
                    .collect()
            }
        }

        #[::uniffi::export]
        impl #name {
            pub fn token(&self) -> u64 {
                self.id.token()
            }
            pub fn set_key(&self, key: #key) {
                self.inner
                    .lock()
                    .unwrap()
                    .switch(self.id, key, ::std::time::Instant::now());
            }
            pub fn snapshot(&self, applied: Option<u64>) -> Option<#snapshot> {
                let state = self
                    .inner
                    .lock()
                    .unwrap()
                    .snapshot(self.id, ::std::time::Instant::now())?;
                Some(#snapshot {
                    revision: state.data_revision,
                    previous: state.previous,reader_panicked:state.reader_panicked,
                    error: state.error.as_deref().cloned(),
                    phase: match state.phase {
                        ::whit_query::Phase::Waiting => #phase::Waiting,
                        ::whit_query::Phase::Queued => #phase::Queued,
                        ::whit_query::Phase::Fetching => #phase::Fetching,
                        ::whit_query::Phase::Idle => #phase::Idle,
                    },
                    payload: match state.payload(applied) {
                        ::whit_query::Payload::Missing => #payload::Missing,
                        ::whit_query::Payload::Unchanged => #payload::Unchanged,
                        ::whit_query::Payload::Updated(value) => #payload::Updated {
                            value: value.clone(),
                        },
                    },
                })
            }
            pub fn unsubscribe(&self) {
                self.inner.lock().unwrap().unsubscribe(self.id);
            }
        }

        impl Drop for #name {
            fn drop(&mut self) {
                self.unsubscribe();
            }
        }
    })
}

fn signature(function: &ItemFn) -> syn::Result<(&Type, &Type, &Type)> {
    let sig = &function.sig;
    if sig.asyncness.is_some()
        || sig.unsafety.is_some()
        || !sig.generics.params.is_empty()
        || sig.inputs.len() != 1
    {
        return Err(Error::new_spanned(
            sig,
            "expected a synchronous, safe, non-generic function with one owned key",
        ));
    }
    let Some(FnArg::Typed(arg)) = sig.inputs.first() else {
        return Err(Error::new_spanned(sig, "expected a free function"));
    };
    let key = &arg.ty;
    if matches!(**key, Type::Reference(_)) {
        return Err(Error::new_spanned(key, "the query key must be owned"));
    }
    let invalid = || Error::new_spanned(&sig.output, "expected Result<Value, Error>");
    let ReturnType::Type(_, ty) = &sig.output else {
        return Err(invalid());
    };
    let Type::Path(path) = ty.as_ref() else {
        return Err(invalid());
    };
    let result = path.path.segments.last().ok_or_else(invalid)?;
    let PathArguments::AngleBracketed(args) = &result.arguments else {
        return Err(invalid());
    };
    let mut args = args.args.iter();
    let (Some(GenericArgument::Type(value)), Some(GenericArgument::Type(error)), None) =
        (args.next(), args.next(), args.next())
    else {
        return Err(invalid());
    };
    if result.ident != "Result" {
        return Err(invalid());
    }

    Ok((key, value, error))
}

#[proc_macro_attribute]
pub fn infinite_query(attr: TokenStream, item: TokenStream) -> TokenStream {
    let args = parse_macro_input!(attr as Args);
    let function = parse_macro_input!(item as ItemFn);
    paging::expand(args, function)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

/// Export an owned-input Result-returning write. Declare the collections
/// invalidated on success, e.g. `#[command(writes = [Products])]`.
#[proc_macro_attribute]
pub fn command(attr: TokenStream, item: TokenStream) -> TokenStream {
    let args = parse_macro_input!(attr as command::Args);
    let function = parse_macro_input!(item as ItemFn);
    command::expand(args, function)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_quote;

    #[test]
    fn invalid_signatures_are_rejected_before_emitting_bindings() {
        let invalid: [ItemFn; 6] = [
            parse_quote!(
                async fn search(k: String) -> Result<u32, String> {
                    todo!()
                }
            ),
            parse_quote!(
                fn search(k: &str) -> Result<u32, String> {
                    todo!()
                }
            ),
            parse_quote!(
                fn search(k: String) -> u32 {
                    todo!()
                }
            ),
            parse_quote!(
                fn search<T>(k: T) -> Result<u32, String> {
                    todo!()
                }
            ),
            parse_quote!(
                fn search(a: u8, b: u8) -> Result<u32, String> {
                    todo!()
                }
            ),
            parse_quote!(
                fn search() -> Result<u32, String> {
                    todo!()
                }
            ),
        ];
        for function in invalid {
            assert!(expand(parse_quote!(Search), function).is_err());
        }
    }

    #[test]
    fn accepts_composite_keys_and_qualified_result_types() {
        let f = parse_quote!(
            fn search(key: Filter) -> std::result::Result<Vec<Row>, Failure> {
                todo!()
            }
        );
        syn::parse2::<syn::File>(expand(parse_quote!(Search), f).unwrap()).unwrap();
    }
}
