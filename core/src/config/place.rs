//! v9 ticket 122: where in its config file a refused value is. The rules (`mappings`, `status`…)
//! say which field each refusal is about; its text stays the rule's own, as the menus show it,
//! and only reading a file puts the field in front.
use super::Value;
type Error = Box<dyn std::error::Error>;

struct Placed {
    /// The field, or both of two that clash.
    fields: Vec<String>,
    error: Error,
}
impl std::fmt::Display for Placed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}
/// Also the rule's own: `main` prints the error it ends with this way.
impl std::fmt::Debug for Placed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.error, f)
    }
}
impl std::error::Error for Placed {}

fn join(outer: &str, inner: &str) -> String {
    let dot = if outer.is_empty() || inner.is_empty() || inner.starts_with('[') {
        ""
    } else {
        "."
    };
    format!("{outer}{dot}{inner}")
}
/// The error is about `field`, or about what it already names inside `field`.
pub(crate) fn at<E: Into<Error>>(field: impl Into<String>) -> impl FnOnce(E) -> Error {
    let field = field.into();
    move |error| match error.into().downcast::<Placed>() {
        Ok(mut placed) => {
            for inner in &mut placed.fields {
                *inner = join(&field, inner);
            }
            placed
        }
        Err(error) => Box::new(Placed {
            fields: vec![field],
            error,
        }),
    }
}
/// The same error in other words.
pub(crate) fn reworded(words: impl Fn(&Error) -> String) -> impl Fn(Error) -> Error {
    move |error| {
        let text = words(&error).into();
        match error.downcast::<Placed>() {
            Ok(placed) => Box::new(Placed {
                error: text,
                ..*placed
            }),
            Err(_) => text,
        }
    }
}
/// The error is a clash between fields `a` and `b`.
pub(crate) fn clash(a: impl Into<String>, b: impl Into<String>, error: impl Into<Error>) -> Error {
    Box::new(Placed {
        fields: vec![a.into(), b.into()],
        error: error.into(),
    })
}

/// The error with its fields in front, each as `place` has it; none for a field it hasn't.
fn named(error: &Error, place: impl Fn(&str) -> Option<String>) -> String {
    let fields = (error.downcast_ref::<Placed>().into_iter())
        .flat_map(|placed| &placed.fields)
        .filter_map(|field| Some(format!("`{}`", place(field)?)))
        .collect::<Vec<_>>();
    match &fields[..] {
        [] => error.to_string(),
        [field] => format!("field {field}: {error}"),
        clash => format!("fields {}: {error}", clash.join(" and ")),
    }
}

/// Where the file has each mapping, by its place in the config: the config sorts them, and
/// keeps a trigger's hard press as its own.
#[derive(Default)]
pub(super) struct Rows(pub(super) Vec<(String, String)>);
impl Rows {
    fn place(&self, field: &str) -> String {
        let row = |(from, to): &(String, String)| {
            (field.strip_prefix(from.as_str())).map(|rest| format!("{to}{rest}"))
        };
        (self.0.iter().find_map(row)).unwrap_or_else(|| field.to_owned())
    }
    /// An error about this file, naming its fields.
    pub(super) fn named(&self, error: Error) -> Error {
        named(&error, |field| Some(self.place(field))).into()
    }
    /// The whole config's error, naming the fields that are in `file`: another file's may be
    /// what doesn't fit.
    pub(super) fn named_in(&self, file: &Value, error: Error) -> Error {
        named(&error, |field| {
            let place = self.place(field);
            file.get(place.split(['.', '[']).next()?)?;
            Some(place)
        })
        .into()
    }
}
