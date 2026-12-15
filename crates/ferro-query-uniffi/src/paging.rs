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
    let (api, read) = crate::args::reader(&function, args.block_on.as_ref())?;
    let (request, window, error) = signature(&api)?;
    let parts = params(request, "Request", 2)?;
    let (filter, key) = (parts[0], parts[1]);
    let name = args.name;
    let limit = args.limit;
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
            quote!(::ferro_query::forward::ForwardPager),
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
            quote!(::ferro_query::paging::Pager),
            quote!(#cursor),
        )
    };
    if let Some(item) = args.item {
        return Err(Error::new_spanned(item, "paged collections read all items"));
    }
    let listen = registration(&args.reads, None);

    let store = format_ident!("{name}Store");
    let wake = format_ident!("{name}Wake");
    let signal = crate::args::signal(&store, &wake);
    let snapshot = format_ident!("{name}Snapshot");
    let rows = format_ident!("{name}Rows");
    let failure = format_ident!("{name}PageError");
    let shared = quote!(::std::sync::Arc<::std::sync::Mutex<#pager<#filter,#key,#row,#error>>>);
    Ok(quote! {
        #function
        #signal

        #[derive(::uniffi::Object)]
        pub struct #store {
            signal: ::std::sync::Mutex<Option<::std::sync::Arc<dyn #wake>>>,
            connection: ::std::sync::Mutex<Option<::ferro_query::changes::Registration>>,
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
            id: ::ferro_query::Observer,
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
        }

        #[derive(::uniffi::Record)]
        pub struct #snapshot {
            pub revision: Option<u64>,
            pub updated: Option<#rows>,
            pub previous: bool,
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
                    connection: ::std::sync::Mutex::new(None),
                    reader: ::std::sync::Arc::new(reader),
                })
            }

        }

        #[::uniffi::export]
        impl #store {
            #[uniffi::constructor]
            pub fn new(idle_limit: u32) -> ::std::sync::Arc<Self> {
                Self::with_reader(idle_limit, #read)
            }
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
            pub fn run_one(&self) -> bool {
                let job = self
                    .inner
                    .lock()
                    .unwrap()
                    .take_ready(::std::time::Instant::now());
                let Some(job) = job else {
                    return false;
                };
                let window = (self.reader)(job.key().clone());
                self.inner.lock().unwrap().complete(job, window);
                true
            }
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
                self.inner
                    .lock()
                    .unwrap()
                    .take_changed()
                    .into_iter()
                    .map(::ferro_query::Observer::token)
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
            pub fn token(&self) -> u64 {
                self.id.token()
            }
            pub fn set_filter(&self, filter: #filter) {
                self.inner.lock().unwrap().set_filter(self.id, filter, ::std::time::Instant::now());
            }
            pub fn visible(&self, revision: u64, start: u32, end: u32) -> bool {
                self.inner.lock().unwrap().visible(
                    self.id,
                    revision,
                    start as usize..end as usize,
                    ::std::time::Instant::now(),
                ) == ::ferro_query::paging::Viewport::Shifted
            }
            pub fn snapshot(&self, applied: Option<u64>) -> Option<#snapshot> {
                let s = self
                    .inner
                    .lock()
                    .unwrap()
                    .snapshot(self.id, ::std::time::Instant::now())?;
                let updated = match s.payload(applied) {
                    ::ferro_query::Payload::Updated(w) => Some(#rows {
                        revision: s.data_revision.unwrap(),
                        items: w.items.clone(),
                        has_before: w.has_before,
                        has_after: w.has_after,
                        anchor_index: w.anchor_index.map(|i| i as u32),
                    }),
                    _ => None,
                };
                let error = s.error.as_deref().map(|e| match e {
                    ::ferro_query::paging::PageError::Source(reason) => #failure::Source {
                        reason: reason.clone(),
                    },
                    ::ferro_query::paging::PageError::OverLimit => #failure::OverLimit,
                    ::ferro_query::paging::PageError::Unordered => #failure::Unordered,
                    ::ferro_query::paging::PageError::InvalidAnchor => {
                        #failure::InvalidAnchor
                    }
                });
                Some(#snapshot {
                    revision: s.data_revision,
                    updated,
                    previous: s.previous,
                    loading: s.phase != ::ferro_query::Phase::Idle,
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
