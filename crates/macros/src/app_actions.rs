//! `#[app_actions]` and `#[derive(ActionValue)]`, for the crate
//! `istmo-app-actions`.
//!
//! The titles, the effects and the schemas are for `istmo-build`, which
//! reads the same source; here they are only checked.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::ext::IdentExt as _;
use syn::spanned::Spanned as _;
use syn::{
    Data, DeriveInput, Fields, FnArg, Ident, ItemTrait, LitStr, PatType, ReturnType, TraitItem,
    TraitItemFn, Type, parse_quote, token,
};

use crate::common::{TraitKind, reject_unsupported_trait_shape};

const LONGEST_ID: usize = 40;

pub(crate) fn expand(attr: &TokenStream, item: TokenStream) -> syn::Result<TokenStream> {
    if !attr.is_empty() {
        return Err(syn::Error::new_spanned(
            attr,
            "`#[app_actions]` takes no arguments",
        ));
    }
    let mut declared: ItemTrait = syn::parse2(item)?;
    reject_unsupported_trait_shape(&declared, TraitKind::AppActions)?;
    let vis = declared.vis.clone();
    let name = declared.ident.clone();
    let set = format_ident!("{name}Set");
    let mut arms = Vec::new();
    for item in &mut declared.items {
        let TraitItem::Fn(method) = item else {
            continue;
        };
        arms.push(method_arm(method)?);
        desugar(method);
    }
    declared
        .supertraits
        .extend::<Vec<syn::TypeParamBound>>(vec![
            parse_quote!(::core::marker::Send),
            parse_quote!(::core::marker::Sync),
            parse_quote!('static),
        ]);
    let doc = format!("The actions of [`{name}`], to give to `AppActions::builder`.");
    Ok(quote! {
        #declared

        #[doc = #doc]
        #[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::default::Default)]
        #vis struct #set<T>(pub T);

        impl<T: #name> ::istmo_app_actions::ActionSet for #set<T> {
            fn run<'a>(
                &'a self,
                action: &'a str,
                arguments: ::istmo_app_actions::Arguments,
                context: ::istmo_app_actions::ActionContext,
            ) -> ::istmo_app_actions::BoxFuture<
                'a,
                ::core::result::Result<
                    ::istmo_app_actions::Outcome,
                    ::istmo_app_actions::ActionError,
                >,
            > {
                ::std::boxed::Box::pin(async move {
                    // An action that takes neither leaves them alone.
                    let _ = (&arguments, &context);
                    match action {
                        #(#arms)*
                        other => ::core::result::Result::Err(
                            ::istmo_app_actions::ActionError::NotFound(
                                ::std::format!("there is no action “{other}”"),
                            ),
                        ),
                    }
                })
            }
        }
    })
}

fn method_arm(method: &mut TraitItemFn) -> syn::Result<TokenStream> {
    let name = method.sig.ident.clone();
    let id = kebab_case(&name.unraw().to_string());
    if id.len() > LONGEST_ID {
        return Err(syn::Error::new_spanned(
            &name,
            format!("the id of an action has at most {LONGEST_ID} characters"),
        ));
    }
    if method.sig.asyncness.is_none() {
        return Err(syn::Error::new_spanned(
            &method.sig,
            "an action is an `async fn`",
        ));
    }
    if !method.attrs.iter().any(|attr| attr.path().is_ident("doc")) {
        return Err(syn::Error::new_spanned(
            &name,
            "an action needs a doc comment: it is the description clients read",
        ));
    }
    check_action_attr(method)?;
    method.attrs.retain(|attr| !attr.path().is_ident("action"));

    let mut arguments = Vec::new();
    let mut has_input = false;
    let mut has_context = false;
    for argument in method.sig.inputs.iter().skip(1) {
        let FnArg::Typed(PatType { ty, .. }) = argument else {
            continue;
        };
        if ends_in(ty, "ActionContext") {
            if has_context {
                return Err(syn::Error::new_spanned(ty, "one `ActionContext` is enough"));
            }
            has_context = true;
            arguments.push(quote!(::core::clone::Clone::clone(&context)));
        } else {
            if has_input {
                return Err(syn::Error::new_spanned(
                    ty,
                    "an action takes one struct with its arguments",
                ));
            }
            has_input = true;
            arguments.push(quote!(arguments.read::<#ty>()?));
        }
    }
    let nothing = (!has_input).then(|| quote!(arguments.nothing()?;));
    let ReturnType::Type(..) = &method.sig.output else {
        return Err(syn::Error::new_spanned(
            &method.sig,
            "an action returns `Result<_, ActionError>`",
        ));
    };
    Ok(quote! {
        #id => {
            #nothing
            let outcome = self.0.#name(#(#arguments),*).await?;
            ::core::result::Result::Ok(
                ::istmo_app_actions::IntoOutcome::into_outcome(outcome),
            )
        }
    })
}

/// `istmo-build` reads the values; a typo is told here, at its place.
fn check_action_attr(method: &TraitItemFn) -> syn::Result<()> {
    let attr = method
        .attrs
        .iter()
        .find(|attr| attr.path().is_ident("action"))
        .ok_or_else(|| {
            syn::Error::new_spanned(
                &method.sig.ident,
                "an action needs `#[action(title = \"…\", effect = \"read\")]`",
            )
        })?;
    let mut has_title = false;
    attr.parse_nested_meta(|meta| {
        if meta.path.is_ident("title") {
            if meta.input.peek(token::Paren) {
                return meta
                    .parse_nested_meta(|language| language.value()?.parse::<LitStr>().map(drop));
            }
            has_title = true;
            return meta.value()?.parse::<LitStr>().map(drop);
        }
        if meta.path.is_ident("effect") {
            let effect: LitStr = meta.value()?.parse()?;
            return match effect.value().as_str() {
                "read" | "change" | "destroy" => Ok(()),
                _ => Err(syn::Error::new(
                    effect.span(),
                    "an effect is `read`, `change` or `destroy`",
                )),
            };
        }
        if meta.path.is_ident("files") || meta.path.is_ident("opens_app") {
            return Ok(());
        }
        Err(meta.error("expected `title`, `effect`, `files` or `opens_app`"))
    })?;
    if has_title {
        Ok(())
    } else {
        Err(syn::Error::new_spanned(attr, "`title` is missing"))
    }
}

fn desugar(method: &mut TraitItemFn) {
    let ReturnType::Type(arrow, output) = &method.sig.output else {
        return;
    };
    let output = output.clone();
    method.sig.output = ReturnType::Type(
        *arrow,
        Box::new(parse_quote! {
            impl ::core::future::Future<Output = #output> + ::core::marker::Send
        }),
    );
    method.sig.asyncness = None;
}

fn ends_in(ty: &Type, name: &str) -> bool {
    matches!(ty, Type::Path(path) if path.path.segments.last().is_some_and(|last| last.ident == name))
}

fn kebab_case(name: &str) -> String {
    let mut kebab = String::with_capacity(name.len());
    for c in name.chars() {
        if c == '_' {
            kebab.push('-');
        } else if c.is_ascii_uppercase() {
            if !kebab.is_empty() {
                kebab.push('-');
            }
            kebab.push(c.to_ascii_lowercase());
        } else {
            kebab.push(c);
        }
    }
    kebab
}

pub(crate) fn derive_value(input: TokenStream) -> syn::Result<TokenStream> {
    let input: DeriveInput = syn::parse2(input)?;
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(
            &input.generics,
            "a type of an action has no generics",
        ));
    }
    match &input.data {
        Data::Struct(data) => derive_struct(&input.ident, &data.fields),
        Data::Enum(data) => {
            let mut variants = Vec::new();
            for variant in &data.variants {
                if !matches!(variant.fields, Fields::Unit) {
                    return Err(syn::Error::new_spanned(
                        variant,
                        "a variant of an action has no data: not every platform has one",
                    ));
                }
                variants.push(&variant.ident);
            }
            Ok(derive_enum(&input.ident, &variants))
        }
        Data::Union(data) => Err(syn::Error::new(
            data.union_token.span(),
            "a union is not a value",
        )),
    }
}

fn derive_struct(name: &Ident, fields: &Fields) -> syn::Result<TokenStream> {
    let Fields::Named(fields) = fields else {
        return Err(syn::Error::new_spanned(
            name,
            "the arguments of an action need names",
        ));
    };
    let idents: Vec<&Ident> = fields
        .named
        .iter()
        .filter_map(|field| field.ident.as_ref())
        .collect();
    let keys: Vec<String> = idents.iter().map(|id| id.unraw().to_string()).collect();
    Ok(quote! {
        #[automatically_derived]
        impl ::istmo_app_actions::ActionValue for #name {
            fn from_json(
                value: &::istmo_app_actions::serde_json::Value,
                files: &::istmo_app_actions::ActionFiles,
            ) -> ::core::result::Result<Self, ::istmo_app_actions::InvalidValue> {
                let fields = ::istmo_app_actions::Fields::new(value, files, &[#(#keys),*])?;
                ::core::result::Result::Ok(Self {
                    #(#idents: fields.take(#keys)?,)*
                })
            }

            fn into_json(
                self,
                files: &mut ::istmo_app_actions::ActionFiles,
            ) -> ::istmo_app_actions::serde_json::Value {
                let mut object = ::istmo_app_actions::serde_json::Map::new();
                #(
                    let value = ::istmo_app_actions::ActionValue::into_json(self.#idents, files);
                    // A result says what there is.
                    if !value.is_null() {
                        object.insert(::std::string::String::from(#keys), value);
                    }
                )*
                let _ = files;
                ::istmo_app_actions::serde_json::Value::Object(object)
            }
        }

        #[automatically_derived]
        impl ::istmo_app_actions::IntoOutcome for #name {
            fn into_outcome(self) -> ::istmo_app_actions::Outcome {
                ::istmo_app_actions::IntoOutcome::into_outcome(
                    ::istmo_app_actions::Reply::from(self),
                )
            }
        }
    })
}

fn derive_enum(name: &Ident, variants: &[&Ident]) -> TokenStream {
    let names: Vec<String> = variants
        .iter()
        .map(|variant| kebab_case(&variant.unraw().to_string()))
        .collect();
    let expected = format!("expected one of: {}", names.join(", "));
    quote! {
        #[automatically_derived]
        impl ::istmo_app_actions::ActionValue for #name {
            fn from_json(
                value: &::istmo_app_actions::serde_json::Value,
                _files: &::istmo_app_actions::ActionFiles,
            ) -> ::core::result::Result<Self, ::istmo_app_actions::InvalidValue> {
                match value.as_str() {
                    #(::core::option::Option::Some(#names) => {
                        ::core::result::Result::Ok(Self::#variants)
                    })*
                    _ => ::core::result::Result::Err(
                        ::istmo_app_actions::InvalidValue::new(#expected),
                    ),
                }
            }

            fn into_json(
                self,
                _files: &mut ::istmo_app_actions::ActionFiles,
            ) -> ::istmo_app_actions::serde_json::Value {
                ::istmo_app_actions::serde_json::Value::from(match self {
                    #(Self::#variants => #names,)*
                })
            }
        }
    }
}
