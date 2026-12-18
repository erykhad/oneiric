//! Serde helpers that never fail: a field of an unexpected shape reads as
//! absent, and a list keeps the items that decode. The CLI's messages have
//! no published schema and change between releases (ADR 0008), so a typed
//! view must never turn a line into an error; the raw JSON keeps the rest.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// `T` if the value decodes as one, else `None` (also for `null`). Use with
/// `#[serde(default, deserialize_with = "lenient::option")]`.
pub(crate) fn option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// The items of a list that decode as `T`, or `None` if the value is not a
/// list. Use with `#[serde(default, deserialize_with = "lenient::list")]`.
pub(crate) fn list<'de, D, T>(deserializer: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let Value::Array(items) = Value::deserialize(deserializer)? else {
        return Ok(None);
    };
    Ok(Some(
        items
            .into_iter()
            .filter_map(|item| serde_json::from_value(item).ok())
            .collect(),
    ))
}

/// A boolean, `false` unless the value is `true`.
pub(crate) fn flag<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Value::deserialize(deserializer)? == Value::Bool(true))
}

/// A string enum that keeps values it does not know: `Other` holds them, so
/// a new value from a newer CLI is data, not an error.
macro_rules! open_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident { $($(#[$vmeta:meta])* $variant:ident = $wire:literal,)* }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum $name {
            $($(#[$vmeta])* $variant,)*
            /// A value this adapter does not know, as the CLI sent it.
            Other(String),
        }

        impl $name {
            /// The value as the CLI writes it.
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $wire,)*
                    Self::Other(other) => other,
                }
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                match value.as_str() {
                    $($wire => Self::$variant,)*
                    _ => Self::Other(value),
                }
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                String::deserialize(deserializer).map(Self::from)
            }
        }
    };
}

pub(crate) use open_enum;

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde_json::json;

    use super::*;

    // `pub`, as the macro makes it, in a private test module.
    #[allow(unreachable_pub)]
    mod colour {
        open_enum! {
            pub enum Colour { Red = "red", DarkBlue = "dark_blue", }
        }
    }
    use colour::Colour;

    #[derive(Debug, Deserialize)]
    struct Sample {
        #[serde(default, deserialize_with = "option")]
        number: Option<f64>,
        #[serde(default, deserialize_with = "list")]
        names: Option<Vec<String>>,
        #[serde(default, deserialize_with = "flag")]
        on: bool,
        #[serde(default, deserialize_with = "option")]
        colour: Option<Colour>,
    }

    fn sample(value: serde_json::Value) -> Sample {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_field_of_the_wrong_shape_reads_as_absent() {
        let s = sample(json!({"number": "12", "names": {"a": 1}, "on": "yes", "colour": 3}));
        assert_eq!(s.number, None);
        assert_eq!(s.names, None);
        assert!(!s.on);
        assert_eq!(s.colour, None);
    }

    #[test]
    fn a_list_keeps_the_items_that_decode() {
        let s = sample(json!({"names": ["a", 1, "b", null]}));
        assert_eq!(s.names.unwrap(), ["a", "b"]);
    }

    #[test]
    fn missing_fields_are_absent() {
        let s = sample(json!({}));
        assert_eq!(s.number, None);
        assert_eq!(s.names, None);
        assert!(!s.on);
    }

    #[test]
    fn an_open_enum_keeps_values_it_does_not_know() {
        let s = sample(json!({"colour": "dark_blue", "number": 0.5, "on": true}));
        assert_eq!(s.colour, Some(Colour::DarkBlue));
        assert_eq!(s.number, Some(0.5));
        assert!(s.on);
        let other = sample(json!({"colour": "teal"})).colour.unwrap();
        assert_eq!(other, Colour::Other("teal".into()));
        assert_eq!(other.as_str(), "teal");
        assert_eq!(Colour::Red.as_str(), "red");
    }
}
