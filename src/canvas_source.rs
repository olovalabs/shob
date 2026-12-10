use std::sync::Arc;

pub(crate) const FOLDER: &str = ".shob/canvas";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CanvasSource {
    Html(Arc<str>),
    Project(Arc<str>),
}

impl CanvasSource {
    pub(crate) fn project(name: &str) -> Option<Self> {
        let name = name.trim();
        ((1..=80).contains(&name.len())
            && name.as_bytes()[0].is_ascii_alphanumeric()
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !matches!(name, "con" | "prn" | "aux" | "nul")
            && !["com", "lpt"].iter().any(|prefix| {
                name.strip_prefix(prefix).is_some_and(|suffix| {
                    suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit()
                })
            }))
        .then(|| Self::Project(Arc::from(name)))
    }

    pub(crate) fn project_path(&self) -> Option<String> {
        match self {
            Self::Project(name) => Some(format!("{FOLDER}/{name}")),
            Self::Html(_) => None,
        }
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Html(a), Self::Html(b)) | (Self::Project(a), Self::Project(b)) => {
                Arc::ptr_eq(a, b)
            }
            _ => false,
        }
    }
}
