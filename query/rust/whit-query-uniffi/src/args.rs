use proc_macro2::TokenStream;
use quote::quote;
use syn::{
    Ident, Path, Token, Type, bracketed,
    parse::{Parse, ParseStream},
};

pub struct Args {
    pub name: Ident,
    pub keep_previous: Option<bool>,
    pub debounce_ms: u32,
    pub loading_delay_ms: u32,
    pub block_on: Option<Path>,
    pub item: Option<Path>,
    pub reads: Vec<Type>,
    pub cursor: Option<Path>,
    pub forward: Option<usize>,
    pub limit: usize,
    pub margin: usize,
    pub paging_options: bool,
    pub position: Option<u32>,
    pub position_name: Option<syn::LitStr>,
}

impl Parse for Args {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut args = Self {
            name: input.parse()?,
            keep_previous: None,
            debounce_ms: 0,
            loading_delay_ms: 150,
            reads: vec![],
            block_on: None,
            item: None,
            cursor: None,
            forward: None,
            limit: 250,
            margin: 15,
            paging_options: false,
            position: None,
            position_name: None,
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
            args.paging_options |= matches!(
                key.to_string().as_str(),
                "limit" | "margin" | "forward" | "cursor" | "position" | "position_name"
            );
            match key.to_string().as_str() {
                "keep_previous" => args.keep_previous = Some(input.parse::<syn::LitBool>()?.value),
                "debounce_ms" => args.debounce_ms = input.parse::<syn::LitInt>()?.base10_parse()?,
                "loading_delay_ms" => {
                    args.loading_delay_ms = input.parse::<syn::LitInt>()?.base10_parse()?
                }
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
                "position" => args.position = Some(input.parse::<syn::LitInt>()?.base10_parse()?),
                "position_name" => args.position_name = Some(input.parse()?),
                "cursor" => args.cursor = Some(input.parse()?),
                "forward" => args.forward = Some(input.parse::<syn::LitInt>()?.base10_parse()?),
                "limit" => args.limit = input.parse::<syn::LitInt>()?.base10_parse()?,
                "margin" => args.margin = input.parse::<syn::LitInt>()?.base10_parse()?,
                _ => return Err(syn::Error::new(key.span(), "unsupported query option")),
            }
        }
        if let Some(name) = &args.position_name {
            if args.position.is_none() {
                return Err(syn::Error::new(
                    name.span(),
                    "position_name requires position",
                ));
            }
            if name.value().is_empty() {
                return Err(syn::Error::new(
                    name.span(),
                    "position_name must not be empty",
                ));
            }
        }
        if args.item.is_some() && args.reads.len() != 1 {
            return Err(input.error("item requires exactly one read collection"));
        }
        Ok(args)
    }
}

pub fn registration(reads: &[Type], item: Option<&Path>) -> TokenStream {
    let invalidate = if let Some(item) = item {
        let collection = &reads[0];
        quote!(store.inner.lock().unwrap().invalidate(
            |key| batch.includes_type(::std::any::TypeId::of::<Self>()) || batch.affects::<#collection>(&#item(key)), ::std::time::Instant::now()
        );)
    } else {
        quote!(let _ = batch; store.refresh();)
    };
    quote! {
        /// Bind to a session once, before handing the store to native clients.
        /// The weak captures prevent the registration from retaining its owner.
        pub fn connect(self: &::std::sync::Arc<Self>, bus: &::whit_query::changes::ChangeBus) {
            self.share_workers(bus);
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
        pub fn listen(self: &::std::sync::Arc<Self>, bus:&::whit_query::changes::ChangeBus,
            wake:impl Fn()+Send+Sync+'static)->::whit_query::changes::Registration {
            let store = ::std::sync::Arc::downgrade(self);
            bus.listen_batch(&[::std::any::TypeId::of::<Self>(), #(::std::any::TypeId::of::<#reads>()),* ],move |batch| {
                if let Some(store)=store.upgrade() {
                    #invalidate
                    wake();
                }
            })
        }
    }
}

pub fn signal(store: &Ident, wake: &Ident, keep: bool, debounce: u32, delay: u32) -> TokenStream {
    quote! {
        impl #store {
            pub fn share_workers(&self,bus:&::whit_query::changes::ChangeBus){
                *self.scheduler.lock().unwrap()=bus.scheduler();
            }
        }
        #[::uniffi::export(callback_interface)]
        pub trait #wake: Send + Sync {
            fn wake(&self);
        }

        #[::uniffi::export]
        impl #store {
            pub fn default_keep_previous(&self)->bool{#keep}
            pub fn default_debounce_ms(&self)->u32{#debounce}
            pub fn default_loading_delay_ms(&self)->u32{#delay}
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

pub fn context(api: &mut syn::ItemFn) -> syn::Result<Option<Type>> {
    if api.sig.inputs.len() != 2 {
        return Ok(None);
    }
    let mut inputs = std::mem::take(&mut api.sig.inputs).into_iter();
    let first = inputs.next().unwrap();
    api.sig.inputs = inputs.collect();
    let syn::FnArg::Typed(arg) = first else {
        return Err(syn::Error::new_spanned(first, "expected a free function"));
    };
    let Type::Reference(reference) = *arg.ty else {
        return Err(syn::Error::new_spanned(
            arg,
            "expected a shared context reference",
        ));
    };
    if reference.mutability.is_some() || reference.lifetime.is_some() {
        return Err(syn::Error::new_spanned(reference, "expected &Context"));
    }
    Ok(Some(*reference.elem))
}

/// A runtime belongs to the application. The generated adapter runs on a read worker.
pub fn reader(
    function: &syn::ItemFn,
    executor: Option<&Path>,
    store: &Ident,
) -> syn::Result<(syn::ItemFn, TokenStream)> {
    let mut api = function.clone();
    let name = &function.sig.ident;
    let context = context(&mut api)?;
    let input = if context.is_some() {
        quote!(context.as_ref(), input)
    } else {
        quote!(input)
    };
    let read = match (api.sig.asyncness.take(), executor) {
        (Some(_), Some(path)) => quote!(move |input| #path(self::#name(#input))),
        (None, None) if context.is_none() => quote!(self::#name),
        (None, None) => quote!(move |input|self::#name(#input)),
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
    let constructor = if let Some(ty) = context {
        quote!(impl #store{
            pub fn new(idle_limit:u32,context: ::std::sync::Arc<#ty>)->::std::sync::Arc<Self>{
                Self::with_reader(idle_limit,#read)
            }
        })
    } else {
        quote!(#[::uniffi::export] impl #store{
            #[uniffi::constructor]
            pub fn new(idle_limit:u32)->::std::sync::Arc<Self>{
                Self::with_reader(idle_limit,#read)
            }
        })
    };
    Ok((api, constructor))
}
