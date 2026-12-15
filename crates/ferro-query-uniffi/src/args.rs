use proc_macro2::TokenStream;
use quote::quote;
use syn::{
    Ident, Path, Token, Type, bracketed,
    parse::{Parse, ParseStream},
};

pub struct Args {
    pub name: Ident,
    pub reads: Vec<Type>,
    pub cursor: Option<Path>,
    pub limit: usize,
    pub margin: usize,
    pub paging_options: bool,
}

impl Parse for Args {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut args = Self {
            name: input.parse()?,
            reads: vec![],
            cursor: None,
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
            args.paging_options |= key != "reads";
            match key.to_string().as_str() {
                "reads" => {
                    let inner;
                    bracketed!(inner in input);
                    args.reads = inner
                        .parse_terminated(Type::parse, Token![,])?
                        .into_iter()
                        .collect();
                }
                "cursor" => args.cursor = Some(input.parse()?),
                "limit" => args.limit = input.parse::<syn::LitInt>()?.base10_parse()?,
                "margin" => args.margin = input.parse::<syn::LitInt>()?.base10_parse()?,
                _ => return Err(syn::Error::new(key.span(), "unsupported query option")),
            }
        }
        Ok(args)
    }
}

pub fn registration(reads: &[Type]) -> TokenStream {
    if reads.is_empty() {
        return quote!();
    }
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
            bus.listen(&[ #(::std::any::TypeId::of::<#reads>()),* ],move || {
                if let Some(store)=store.upgrade() {
                    store.refresh();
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
