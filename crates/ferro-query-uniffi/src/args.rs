use proc_macro2::TokenStream;
use quote::quote;
use syn::{
    Ident, Path, Token, Type, bracketed,
    parse::{Parse, ParseStream},
};

pub struct Args {
    pub name: Ident,
    pub block_on: Option<Path>,
    pub item: Option<Path>,
    pub reads: Vec<Type>,
    pub cursor: Option<Path>,
    pub forward: Option<usize>,
    pub limit: usize,
    pub margin: usize,
    pub paging_options: bool,
}

impl Parse for Args {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut args = Self {
            name: input.parse()?,
            reads: vec![],
            block_on: None,
            item: None,
            cursor: None,
            forward: None,
            limit: 250,
            margin: 15,
            paging_options: false,
        };
        let mut keys = std::collections::HashSet::new();
        while !input.is_empty() {
            input.parse::<Token![,]>()?;
            if input.is_empty() {
                break;
            }
            let key: Ident = input.parse()?;
            if !keys.insert(key.to_string()) {
                return Err(syn::Error::new(key.span(), "duplicate query option"));
            }
            input.parse::<Token![=]>()?;
            args.paging_options |= key != "reads" && key != "item" && key != "block_on";
            match key.to_string().as_str() {
                "block_on" => args.block_on = Some(input.parse()?),
                "item" => args.item = Some(input.parse()?),
                "reads" => {
                    let inner;
                    bracketed!(inner in input);
                    args.reads = inner
                        .parse_terminated(Type::parse, Token![,])?
                        .into_iter()
                        .collect();
                }
                "cursor" => args.cursor = Some(input.parse()?),
                "forward" => args.forward = Some(input.parse::<syn::LitInt>()?.base10_parse()?),
                "limit" => args.limit = input.parse::<syn::LitInt>()?.base10_parse()?,
                "margin" => args.margin = input.parse::<syn::LitInt>()?.base10_parse()?,
                _ => return Err(syn::Error::new(key.span(), "unsupported query option")),
            }
        }
        if args.item.is_some() && args.reads.len() != 1 {
            return Err(input.error("item requires exactly one read collection"));
        }
        Ok(args)
    }
}

pub fn registration(reads: &[Type], item: Option<&Path>) -> TokenStream {
    if reads.is_empty() {
        return quote!();
    }
    let invalidate = if let Some(item) = item {
        let collection = &reads[0];
        quote!(store.inner.lock().unwrap().invalidate(
            |key| batch.affects::<#collection>(&#item(key)), ::std::time::Instant::now()
        );)
    } else {
        quote!(let _ = batch; store.refresh();)
    };
    quote! {
        /// Bind to a session once, before handing the store to native clients.
        /// The weak captures prevent the registration from retaining its owner.
        pub fn connect(self: &::std::sync::Arc<Self>, bus: &::ferro_query::changes::ChangeBus) {
            let weak = ::std::sync::Arc::downgrade(self);
            let registration = self.listen(bus, move || {
                if let Some(store) = weak.upgrade() {
                    let signal = store.signal.lock().unwrap().clone();
                    if let Some(signal) = signal { signal.wake(); }
                }
            });
            *self.connection.lock().unwrap() = Some(registration);
        }

        /// Register once with the owning session. The wake callback should enqueue
        /// a driver wakeup. It is never called while the store lock is held.
        pub fn listen(self: &::std::sync::Arc<Self>, bus:&::ferro_query::changes::ChangeBus,
            wake:impl Fn()+Send+Sync+'static)->::ferro_query::changes::Registration {
            let store = ::std::sync::Arc::downgrade(self);
            bus.listen_batch(&[ #(::std::any::TypeId::of::<#reads>()),* ],move |batch| {
                if let Some(store)=store.upgrade() {
                    #invalidate
                    wake();
                }
            })
        }
    }
}

pub fn signal(store: &Ident, wake: &Ident) -> TokenStream {
    quote! {
        #[::uniffi::export(callback_interface)]
        pub trait #wake: Send + Sync {
            fn wake(&self);
        }

        #[::uniffi::export]
        impl #store {
            pub fn set_waker(&self, callback: Box<dyn #wake>) {
                let old = self.signal.lock().unwrap().replace(callback.into());
                drop(old);
            }

            pub fn clear_waker(&self) {
                let old = self.signal.lock().unwrap().take();
                drop(old);
            }
        }
    }
}

/// A runtime belongs to the application. The generated adapter runs on a read worker.
pub fn reader(
    function: &syn::ItemFn,
    executor: Option<&Path>,
) -> syn::Result<(syn::ItemFn, TokenStream)> {
    let mut api = function.clone();
    let name = &function.sig.ident;
    let read = match (api.sig.asyncness.take(), executor) {
        (Some(_), Some(path)) => quote!(|input| #path(self::#name(input))),
        (None, None) => quote!(self::#name),
        (Some(token), None) => {
            return Err(syn::Error::new_spanned(
                token,
                "async readers require block_on = path",
            ));
        }
        (None, Some(path)) => {
            return Err(syn::Error::new_spanned(
                path,
                "block_on requires an async reader",
            ));
        }
    };
    Ok((api, read))
}
