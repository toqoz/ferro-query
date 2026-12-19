use crate::signature;
use heck::ToUpperCamelCase;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{
    Error, Ident, ItemFn, Token, Type, bracketed,
    parse::{Parse, ParseStream},
};

pub struct Args {
    name: Option<Ident>,
    writes: Vec<Type>,
    external: bool,
    policy: Ident,
    key: Option<syn::Path>,
    lanes: Option<Type>,
    export: bool,
    item: Option<syn::Path>,
    trace: Option<syn::Path>,
}

impl Parse for Args {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let name = if input.peek(Ident) && !input.peek2(Token![=]) {
            let name = input.parse()?;
            input.parse::<Token![,]>()?;
            Some(name)
        } else {
            None
        };
        let mut item = None;
        let mut writes = None;
        let mut external = false;
        let mut policy = None;
        let mut lane = None;
        let mut trace = None;
        let mut lanes = None;
        let mut export = None;
        while !input.is_empty() {
            let key: Ident = input.parse()?;
            input.parse::<Token![=]>()?;
            match key.to_string().as_str() {
                "trace" if trace.is_none() => trace = Some(input.parse()?),
                "key" if lane.is_none() => lane = Some(input.parse()?),
                "lanes" if lanes.is_none() => lanes = Some(input.parse()?),
                "export" if export.is_none() => {
                    export = Some(input.parse::<syn::LitBool>()?.value);
                }
                "item" if item.is_none() => item = Some(input.parse()?),
                "notify" if !external => {
                    let mode: Ident = input.parse()?;
                    if mode != "external" {
                        return Err(Error::new(mode.span(), "expected external"));
                    }
                    external = true;
                }
                "writes" if writes.is_none() => {
                    let body;
                    bracketed!(body in input);
                    let types = body.parse_terminated(Type::parse, Token![,])?;
                    if types.is_empty() {
                        return Err(Error::new(
                            key.span(),
                            "writes requires at least one collection",
                        ));
                    }
                    writes = Some(types.into_iter().collect());
                }
                "concurrency" if policy.is_none() => {
                    let value: Ident = input.parse()?;
                    policy = Some(match value.to_string().as_str() {
                        "parallel" => format_ident!("Parallel"),
                        "serial" => format_ident!("Serial"),
                        "reject" => format_ident!("Reject"),
                        _ => {
                            return Err(Error::new(
                                value.span(),
                                "expected serial, reject or parallel",
                            ));
                        }
                    });
                }
                _ => {
                    return Err(Error::new(
                        key.span(),
                        "duplicate or unsupported command option",
                    ));
                }
            }
            if !input.is_empty() {
                input.parse::<Token![,]>()?;
            }
        }
        if let (Some(ty), None) = (&lanes, &lane) {
            return Err(Error::new_spanned(ty, "lanes requires key"));
        }
        Ok(Self {
            name,
            lanes,
            export: export.unwrap_or(true),
            external,
            writes: if external {
                writes.unwrap_or_default()
            } else {
                writes.ok_or_else(|| input.error("expected writes = [Collection]"))?
            },
            policy: policy.unwrap_or_else(|| format_ident!("Serial")),
            key: lane,
            trace,
            item,
        })
    }
}

pub fn expand(args: Args, function: ItemFn) -> syn::Result<TokenStream> {
    let mut api = function.clone();
    let write_fn = &function.sig.ident;
    let (context, writer) = if let Some(ty) = crate::args::context(&mut api)? {
        (
            quote!(, context: ::std::sync::Arc<#ty>),
            quote!(move |input|self::#write_fn(context.as_ref(),input)),
        )
    } else {
        (quote!(), quote!(self::#write_fn))
    };
    let (input, output, error) = signature(&api)?;
    let write = &function.sig.ident;
    let name = args.name.unwrap_or_else(|| {
        format_ident!(
            "{}",
            write
                .to_string()
                .trim_start_matches("r#")
                .to_upper_camel_case()
        )
    });
    let command = format_ident!("{name}Command");
    let outcome = format_ident!("{name}Outcome");
    let writes = args.writes;
    let mark = if args.external {
        if let Some(item) = args.item {
            return Err(Error::new_spanned(
                item,
                "external notifications own item selection",
            ));
        }
        quote!(let _=(changes,input);)
    } else if let Some(item) = args.item {
        if writes.len() != 1 {
            return Err(Error::new_spanned(
                item,
                "item requires exactly one write collection",
            ));
        }
        let collection = &writes[0];
        quote!(changes.mark_item::<#collection>(#item(input));)
    } else {
        quote!(let _ = input; #(changes.mark::<#writes>();)*)
    };
    let policy = args.policy;
    let parallel = policy == "Parallel";
    let reject = policy == "Reject";
    if parallel && args.key.is_some() {
        return Err(Error::new_spanned(
            policy,
            "parallel commands do not need a key",
        ));
    }
    let reject_all = args.key.is_none();
    let (lanes, key) = match (&args.lanes, args.key) {
        (Some(ty), Some(path)) => (
            quote!(, lanes: &::whit_query::command::Lanes<#ty>),
            quote!(.on(lanes, #path)),
        ),
        (None, Some(path)) => (
            quote!(),
            quote!(.on(&::whit_query::command::Lanes::default(), #path)),
        ),
        _ => (quote!(), quote!()),
    };
    let lanes_arg = args.lanes.as_ref().map(|_| quote!(lanes,));
    let (object, outcome_derive, export) = if args.export {
        (
            quote!(#[derive(::uniffi::Object)]),
            quote!(#[derive(::uniffi::Enum)]),
            quote!(#[::uniffi::export]),
        )
    } else {
        (quote!(), quote!(), quote!())
    };
    let (success, ok) = if matches!(output,Type::Tuple(t) if t.elems.is_empty()) {
        (quote!(Success), quote!(Ok(()) => #outcome::Success))
    } else {
        (
            quote!(Success {value:#output}),
            quote!(Ok(value) => #outcome::Success{value}),
        )
    };
    let traced = args.trace.map(|trace| quote! {
        pub fn run_command_traced(&self, input: #input, parent: ::std::sync::Arc<#trace>) -> #outcome {
            parent.in_scope(|| self.run_command(input))
        }
    });
    Ok(quote! {
        #function

        #outcome_derive
        pub enum #outcome {
            #success,
            Failed { reason: #error },
            Busy,
        }

        #object
        pub struct #command {
            inner: ::whit_query::command::Command<#input, #output, #error>,
        }

        impl ::whit_query::changes::Writes for #command {
            fn writes()->Vec<::std::any::TypeId>{vec![#(::std::any::TypeId::of::<#writes>()),*]}
        }
        impl #command {
            pub fn new(bus: &::whit_query::changes::ChangeBus #lanes #context) -> ::std::sync::Arc<Self> {
                Self::with_writer(bus, #lanes_arg #writer)
            }

            pub fn with_writer(
                bus: &::whit_query::changes::ChangeBus #lanes,
                writer: impl Fn(#input) -> ::std::result::Result<#output, #error> + Send + Sync + 'static,
            ) -> ::std::sync::Arc<Self> {
                ::std::sync::Arc::new(Self {
                    inner: ::whit_query::command::Command::scoped(
                        bus.clone(),
                        ::whit_query::command::Concurrency::#policy,
                        |changes,input| { #mark },
                        writer,
                    ) #key,
                })
            }
        }

        #export
        impl #command {
            #traced
            pub fn rejects_overlap(&self)->bool {#reject && #reject_all}
            pub fn allows_parallel(&self) -> bool { #parallel }

            /// Blocking call. Native applications should use the generated async model.
            pub fn run_command(&self, input: #input) -> #outcome {
                match ::whit_query::__private::command(
                    stringify!(#command), || self.inner.execute(input),
                ) {
                    #ok,
                    Err(::whit_query::command::CommandError::Busy) => #outcome::Busy,
                    Err(::whit_query::command::CommandError::Failed(reason)) => #outcome::Failed { reason },
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_invalid_options() {
        for s in [
            "",
            "writes=[]",
            "writes=[A],writes=[B]",
            "writes=[A], concurrency=retry",
            "reads=[A]",
            "writes=[A], lanes=u32",
            "writes=[A], export=no",
        ] {
            assert!(syn::parse_str::<Args>(s).is_err(), "{s}");
        }
    }
}
