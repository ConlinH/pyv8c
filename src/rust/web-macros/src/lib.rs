//! Compile local numeric Web API declarations to Rust entries. This macro does
//! not see the IDL archive or govern which properties are exposed in a Realm.
use proc_macro::TokenStream;
use quote::quote;
use syn::{
    Attribute, FnArg, ImplItem, ItemImpl, LitStr, Meta, Pat, Token, parse::Parse,
    parse::ParseStream,
};

struct Interface {
    name: LitStr,
    writable: Option<LitStr>,
}

impl Parse for Interface {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let name = input.parse()?;
        let writable = if input.is_empty() {
            None
        } else {
            input.parse::<Token![,]>()?;
            let key: syn::Ident = input.parse()?;
            if key != "writable" {
                return Err(syn::Error::new(
                    key.span(),
                    "expected writable = <derived interface>",
                ));
            }
            input.parse::<Token![=]>()?;
            Some(input.parse()?)
        };
        Ok(Self { name, writable })
    }
}

#[proc_macro_attribute]
pub fn web_interface(attr: TokenStream, item: TokenStream) -> TokenStream {
    let interface = syn::parse_macro_input!(attr as Interface);
    let implementation = syn::parse_macro_input!(item as ItemImpl);
    expand(interface, implementation).unwrap_or_else(|error| error.into_compile_error().into())
}

fn member(attr: &Attribute, ident: &syn::Ident) -> syn::Result<LitStr> {
    if matches!(attr.meta, Meta::Path(_)) {
        Ok(LitStr::new(&ident.to_string(), ident.span()))
    } else {
        attr.parse_args()
    }
}

fn expand(interface: Interface, mut implementation: ItemImpl) -> syn::Result<TokenStream> {
    let ty = &implementation.self_ty;
    let base = &interface.name;
    let derived = interface.writable.as_ref();
    let setters = implementation
        .items
        .iter()
        .filter_map(|item| {
            let ImplItem::Fn(method) = item else {
                return None;
            };
            let setter = method
                .attrs
                .iter()
                .find(|attr| attr.path().is_ident("setter"))?;
            Some(member(setter, &method.sig.ident).map(|name| name.value()))
        })
        .collect::<syn::Result<Vec<_>>>()?;
    let mut entries = Vec::new();
    for item in &mut implementation.items {
        let ImplItem::Fn(method) = item else { continue };
        let ident = &method.sig.ident;
        let mut attributes = Vec::new();
        for attr in std::mem::take(&mut method.attrs) {
            let Some(kind) = attr.path().get_ident().map(ToString::to_string) else {
                method.attrs.push(attr);
                continue;
            };
            let action = match kind.as_str() {
                "constructor" => "Construct",
                "static_method" => "Static",
                "getter" => "Get",
                "setter" => "Set",
                "method" => "Method",
                _ => {
                    method.attrs.push(attr);
                    continue;
                }
            };
            let name = if action == "Construct" {
                LitStr::new("", ident.span())
            } else {
                member(&attr, ident)?
            };
            attributes.push((action, name));
        }
        if attributes.is_empty() {
            continue;
        }
        let mut fields = Vec::new();
        let mut arguments = Vec::new();
        for argument in &mut method.sig.inputs {
            let FnArg::Typed(typed) = argument else {
                continue;
            };
            let Pat::Ident(parameter) = typed.pat.as_ref() else {
                return Err(syn::Error::new_spanned(&typed.pat, "expected named input"));
            };
            let index = fields.len();
            fields.push(parameter.ident.to_string());
            let fallback = match typed
                .attrs
                .iter()
                .position(|a| a.path().is_ident("default"))
            {
                Some(i) => typed.attrs.remove(i).parse_args::<syn::LitFloat>()?,
                None => syn::LitFloat::new("0.0", ident.span()),
            };
            arguments.push(quote!(_args.get(#index).copied().unwrap_or(#fallback)));
        }
        for (kind, name) in attributes {
            let factory = matches!(kind, "Construct" | "Static");
            if factory == method.sig.receiver().is_some()
                || kind == "Get" && !fields.is_empty()
                || kind == "Set" && fields.len() != 1
            {
                return Err(syn::Error::new_spanned(
                    &method.sig,
                    "invalid Web API signature",
                ));
            }
            // The read-only and writable interfaces share a payload. Constructors
            // and shadowed attributes belong to both; other methods are inherited.
            let mut owners = vec![base];
            if let Some(writable) = derived {
                if kind == "Set" {
                    owners.clear();
                }
                if factory || kind == "Set" || kind == "Get" && setters.contains(&name.value()) {
                    owners.push(writable);
                }
            }
            let action = syn::Ident::new(kind, ident.span());
            for owner in owners {
                let parent = if owner.value() == base.value() {
                    quote!(None)
                } else {
                    quote!(Some(#base))
                };
                let call = if factory {
                    quote! {
                        let value: #ty = <#ty>::#ident(#(#arguments),*);
                        crate::object::Value::Object(crate::object::Object::new(#owner, #parent, value))
                    }
                } else {
                    let result = if kind == "Set" {
                        quote! { target.#ident(#(#arguments),*); crate::object::Value::Undefined }
                    } else {
                        quote! { crate::object::Value::from(target.#ident(#(#arguments),*)) }
                    };
                    quote! {
                        let Some(target) = _receiver.and_then(|o| o.borrow::<#ty>(#owner)) else {
                            return crate::object::Value::Undefined;
                        };
                        #result
                    }
                };
                entries.push(quote! {
                    output.push(crate::object::Capability {
                        interface: #owner, member: #name, action: crate::Action::#action,
                        fields: &[#(#fields),*], invoke: |_receiver, _args| { #call },
                    });
                });
            }
        }
    }
    Ok(quote! {
        #implementation
        pub(super) fn register(output: &mut Vec<crate::object::Capability>) { #(#entries)* }
    }
    .into())
}
