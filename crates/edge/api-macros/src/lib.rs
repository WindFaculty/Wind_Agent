//! `#[dto]`: one attribute for every type on the API v4 wire.
//!
//! It adds the derives and the serde rules shared by the whole contract, so a
//! type only states its fields:
//!
//! - unknown fields are rejected;
//! - an `Option` field may be omitted and is never `null`;
//! - enum values are `snake_case`; an enum with data is tagged by `type`
//!   (override with `#[dto(tag = "...")]`, add `content = "..."` if needed).

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::quote;
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::{Field, Fields, Item, LitStr, Meta, Token, Type, parse_macro_input};

#[proc_macro_attribute]
pub fn dto(args: TokenStream, input: TokenStream) -> TokenStream {
    let item = parse_macro_input!(input as Item);
    expand(args.into(), item)
        .unwrap_or_else(|error| error.to_compile_error())
        .into()
}

fn expand(args: Tokens, item: Item) -> syn::Result<Tokens> {
    let derives = quote!(
        Debug,
        Clone,
        PartialEq,
        ::serde::Serialize,
        ::serde::Deserialize,
        ::schemars::JsonSchema
    );
    match item {
        Item::Struct(mut item) => {
            if !args.is_empty() {
                return Err(syn::Error::new_spanned(args, "a struct takes no options"));
            }
            mark_optional(&mut item.fields);
            Ok(quote! {
                #[derive(#derives)]
                #[serde(deny_unknown_fields)]
                #item
            })
        }
        Item::Enum(mut item) => {
            let has_data = item
                .variants
                .iter()
                .any(|variant| !matches!(variant.fields, Fields::Unit));
            if !has_data {
                if !args.is_empty() {
                    return Err(syn::Error::new_spanned(
                        args,
                        "an enum without data takes no options",
                    ));
                }
                return Ok(quote! {
                    #[derive(Copy, Eq, Hash, PartialOrd, Ord, #derives)]
                    #[serde(rename_all = "snake_case")]
                    #item
                });
            }
            for variant in &mut item.variants {
                mark_optional(&mut variant.fields);
            }
            let (tag, content) = enum_options(args)?;
            let content = content.map(|content| quote!(, content = #content));
            Ok(quote! {
                #[derive(#derives)]
                #[serde(tag = #tag #content, rename_all = "snake_case", deny_unknown_fields)]
                #item
            })
        }
        other => Err(syn::Error::new_spanned(other, "expected a struct or enum")),
    }
}

fn enum_options(args: Tokens) -> syn::Result<(LitStr, Option<LitStr>)> {
    let mut tag = LitStr::new("type", proc_macro2::Span::call_site());
    let mut content = None;
    for meta in Punctuated::<Meta, Token![,]>::parse_terminated.parse2(args)? {
        let pair = meta.require_name_value()?;
        let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(value),
            ..
        }) = &pair.value
        else {
            return Err(syn::Error::new_spanned(&pair.value, "expected a string"));
        };
        if pair.path.is_ident("tag") {
            tag = value.clone();
        } else if pair.path.is_ident("content") {
            content = Some(value.clone());
        } else {
            return Err(syn::Error::new_spanned(
                &pair.path,
                "expected `tag` or `content`",
            ));
        }
    }
    Ok((tag, content))
}

fn mark_optional(fields: &mut Fields) {
    let Fields::Named(fields) = fields else {
        return;
    };
    for field in &mut fields.named {
        if is_option(field) {
            field.attrs.push(syn::parse_quote!(
                #[serde(
                    default,
                    skip_serializing_if = "Option::is_none",
                    deserialize_with = "crate::value::present"
                )]
            ));
        }
    }
}

fn is_option(field: &Field) -> bool {
    matches!(&field.ty, Type::Path(path)
        if path.path.segments.last().is_some_and(|segment| segment.ident == "Option"))
}
