use crate::{
    args::{Args, registration},
    signature,
};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Error, GenericArgument, ItemFn, PathArguments, Type};

fn params<'a>(ty: &'a Type, name: &str, count: usize) -> syn::Result<Vec<&'a Type>> {
    let invalid = || Error::new_spanned(ty, format!("expected {name} with {count} type arguments"));
    let Type::Path(path) = ty else {
        return Err(invalid());
    };
    let part = path.path.segments.last().ok_or_else(invalid)?;
    let PathArguments::AngleBracketed(args) = &part.arguments else {
        return Err(invalid());
    };
    if part.ident != name || args.args.len() != count {
        return Err(invalid());
    }
    args.args
        .iter()
        .map(|a| match a {
            GenericArgument::Type(t) => Ok(t),
            _ => Err(invalid()),
        })
        .collect()
}

pub fn expand(args: Args, function: ItemFn) -> syn::Result<TokenStream> {
    let store = format_ident!("{}Store", args.name);
    let (api, constructor) = crate::args::reader(&function, args.block_on.as_ref(), &store)?;
    let (request, window, error) = signature(&api)?;
    let parts = params(request, "Request", 2)?;
    let (filter, key) = (parts[0], parts[1]);
    let name = args.name;
    let limit = args.limit;
    if args.position.is_some() && (args.forward.is_some() || args.position == Some(0)) {
        return Err(Error::new(
            name.span(),
            "position requires a seekable pager and a nonzero schema version",
        ));
    }
    let exact = if args.forward.is_some() {
        quote!(false)
    } else {
        quote!(
            s.value
                .as_deref()
                .is_some_and(|w| inner.anchor_exact(self.id, w))
        )
    };
    // Opt-in serde format: no persistence requirements for existing query types.
    let (position_store, position_handle) = if let Some(version) = args.position {
        // An explicit name keeps saved positions valid when the query moves
        // between modules; the default follows the Rust path.
        let schema = match &args.position_name {
            Some(explicit) => quote!(#explicit),
            None => quote!(concat!(module_path!(), "::", stringify!(#name))),
        };
        (
            quote! {
                pub fn position_anchor(&self, filter: #filter, token: String) -> Option<#key> {
                    let (version, query, saved_filter, cursor): (u32, String, ::whit_query::__private::serde_json::Value, #key) =
                        ::whit_query::__private::serde_json::from_str(&token).ok()?;
                    if version != #version || query != #schema
                        || saved_filter != ::whit_query::__private::serde_json::to_value(&filter).ok()? {
                        return None;
                    }
                    Some(cursor)
                }
            },
            quote! {
                pub fn position_at(&self, revision: u64, index: u32) -> Option<String> {
                    let (filter, cursor) = self.inner.lock().unwrap()
                        .position_at(self.id, revision, index as usize, ::std::time::Instant::now())?;
                    let filter = ::whit_query::__private::serde_json::to_value(&filter).ok()?;
                    ::whit_query::__private::serde_json::to_string(&(#version as u32, #schema, filter, cursor)).ok()
                }
            },
        )
    } else {
        (quote!(), quote!())
    };
    let margin = args.margin;
    let (row, pager, mode) = if let Some(retain) = args.forward {
        if args.cursor.is_some()
            || retain < 2
            || limit == 0
            || margin >= limit
            || limit.saturating_mul(retain) > u32::MAX as usize
        {
            return Err(Error::new(
                name.span(),
                "forward requires at least two pages, a valid limit and margin, and no cursor function",
            ));
        }
        (
            params(window, "ForwardPage", 2)?[0],
            quote!(::whit_query::forward::ForwardPager),
            quote!(#retain),
        )
    } else {
        let cursor = args.cursor.ok_or_else(|| {
            Error::new(
                name.span(),
                "specify cursor = row_key or forward = retained_page_count",
            )
        })?;
        if limit < 3 || limit > u32::MAX as usize || margin >= limit.div_ceil(2) - 1 {
            return Err(Error::new(name.span(), "invalid window limit or margin"));
        }
        (
            params(window, "Window", 1)?[0],
            quote!(::whit_query::paging::Pager),
            quote!(#cursor),
        )
    };
    if let Some(item) = args.item {
        return Err(Error::new_spanned(item, "paged collections read all items"));
    }
    let listen = registration(&args.reads, None);

    let reads = &args.reads;
    let wake = format_ident!("{name}Wake");
    let keep = args.keep_previous.unwrap_or(true);
    let debounce = args.debounce_ms;
    let signal = crate::args::signal(&store, &wake, keep, args.debounce_ms, args.loading_delay_ms);
    let snapshot = format_ident!("{name}Snapshot");
    let rows = format_ident!("{name}Rows");
    let failure = format_ident!("{name}PageError");
    let shared = quote!(::std::sync::Arc<::std::sync::Mutex<#pager<#filter,#key,#row,#error>>>);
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
                dyn Fn(
                        #request,
                    )
                        -> ::std::result::Result<#window, #error>
                    + Send
                    + Sync,
            >,
        }

        #[derive(::uniffi::Object)]
        pub struct #name {
            inner: #shared,
            id: ::whit_query::Observer,
        }

        #[derive(::uniffi::Enum)]
        pub enum #failure {
            Source { reason: #error },
            OverLimit,
            InvalidAnchor,
            Unordered,
        }

        #[derive(::uniffi::Record)]
        pub struct #rows {
            pub revision: u64,
            pub items: Vec<#row>,
            pub has_before: bool,
            pub has_after: bool,
            pub anchor_index: Option<u32>,
            pub anchor_exact: bool,
        }

        #[derive(::uniffi::Record)]
        pub struct #snapshot {
            pub revision: Option<u64>,
            pub updated: Option<#rows>,
            pub previous: bool, pub reader_panicked: bool,
            pub loading: bool,
            pub error: Option<#failure>,
        }

        impl #store {
            #listen
            pub fn with_reader(
                idle_limit: u32,
                reader: impl Fn(
                    #request,
                )
                    -> ::std::result::Result<#window, #error>
                + Send
                + Sync
                + 'static,
            ) -> ::std::sync::Arc<Self> {
                let pager = #pager::new(
                    ::std::num::NonZeroUsize::new(#limit).unwrap(),
                    #margin,
                    idle_limit as usize,
                    #mode,
                );
                ::std::sync::Arc::new(Self {
                    inner: ::std::sync::Arc::new(::std::sync::Mutex::new(pager)),
                    signal: ::std::sync::Mutex::new(None),
                    scheduler:Default::default(),connection: ::std::sync::Mutex::new(None),
                    reader: ::std::sync::Arc::new(reader),
                })
            }

        }

        #[::uniffi::export]
        impl #store {
            #position_store
            pub fn observe_at(
                &self,
                filter: #filter,
                anchor: Option<#key>,
            ) -> ::std::sync::Arc<#name> {
                let id = self
                    .inner
                    .lock()
                    .unwrap()
                    .observe(filter, anchor, ::std::time::Instant::now());
                ::std::sync::Arc::new(#name {
                    inner: self.inner.clone(),
                    id,
                })
            }
            pub fn observe(
                &self,
                filter: #filter,
            ) -> ::std::sync::Arc<#name> {
                self.observe_at(filter, None)
            }
            pub fn edge_waits(&self) -> u64 {self.inner.lock().unwrap().edge_waits()}
            pub fn observer_count(&self) -> u64 {
                self.inner.lock().unwrap().observer_count() as u64
            }
            pub fn last_read_us(&self) -> Option<u64> {
                self.inner.lock().unwrap().last_read().map(|d| d.as_micros().min(u64::MAX as u128) as u64)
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
                let scope = ::whit_query::changes::ReadScope::for_store::<Self>(
                    self.connection.lock().unwrap().as_ref(), job.cancellation(),
                );
                let outcome = ::std::panic::catch_unwind(::std::panic::AssertUnwindSafe(||
                    ::whit_query::__private::run(stringify!(#store), || {
                        scope.run(|| (self.reader)(job.key().clone()))
                    }, |result| (
                        ::whit_query::__private::reader_outcome(&job, result),
                        result.as_ref().ok().map(|page| page.items.len()),
                    ))
                ));
                let mut inner = self.inner.lock().unwrap();
                match outcome {
                    Ok(result) => { inner.complete(job,result); }
                    Err(_) => inner.reader_panicked(job),
                }
                true
            }
            pub fn discard(&self){ self.inner.lock().unwrap().discard(::std::time::Instant::now()); }
            pub fn refresh(&self) {
                self.inner
                    .lock()
                    .unwrap()
                    .refresh(::std::time::Instant::now());
            }
            pub fn set_paused(&self, paused: bool) {
                self.inner.lock().unwrap().set_paused(paused);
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
            pub fn wake_after_ms(&self) -> Option<u64> {
                self.inner.lock().unwrap().next_deadline().map(|t| {
                    t.saturating_duration_since(::std::time::Instant::now())
                        .as_nanos()
                        .div_ceil(1_000_000) as u64
                })
            }
        }

        #[::uniffi::export]
        impl #name {
            #position_handle
            pub fn token(&self) -> u64 {
                self.id.token()
            }
            pub fn switch_filter(&self,filter:#filter,keep_previous:bool,debounce_ms:u32){
                self.inner.lock().unwrap().set_filter_with(self.id,filter,::whit_query::Options{
                    keep_previous,debounce: ::std::time::Duration::from_millis(debounce_ms.into())
                },::std::time::Instant::now());
            }
            pub fn set_filter(&self, filter: #filter) {
                self.switch_filter(filter, #keep, #debounce);
            }
            pub fn visible(&self, revision: u64, start: u32, end: u32) -> bool {
                self.inner.lock().unwrap().visible(
                    self.id,
                    revision,
                    start as usize..end as usize,
                    ::std::time::Instant::now(),
                ) == ::whit_query::paging::Viewport::Shifted
            }
            pub fn snapshot(&self, applied: Option<u64>) -> Option<#snapshot> {
                let (s,anchor_index,anchor_exact) = {
                    let inner=self.inner.lock().unwrap();
                    let s=inner.snapshot(self.id,::std::time::Instant::now())?;
                    let index=s.value.as_deref().and_then(|w|inner.restoration_index(self.id,w));
                    let exact = #exact;
                    (s,index,exact)
                };
                let updated = match s.payload(applied) {
                    ::whit_query::Payload::Updated(w) => Some(#rows {
                        revision: s.data_revision.unwrap(),
                        items: w.items.clone(),
                        has_before: w.has_before,
                        has_after: w.has_after,
                        anchor_index: anchor_index.map(|i| i as u32),
                        anchor_exact,
                    }),
                    _ => None,
                };
                let error = s.error.as_deref().map(|e| match e {
                    ::whit_query::paging::PageError::Source(reason) => #failure::Source {
                        reason: reason.clone(),
                    },
                    ::whit_query::paging::PageError::OverLimit => #failure::OverLimit,
                    ::whit_query::paging::PageError::Unordered => #failure::Unordered,
                    ::whit_query::paging::PageError::InvalidAnchor => {
                        #failure::InvalidAnchor
                    }
                });
                Some(#snapshot {
                    revision: s.data_revision,
                    updated,
                    previous: s.previous,reader_panicked:s.reader_panicked,
                    loading: s.phase != ::whit_query::Phase::Idle,
                    error,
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
