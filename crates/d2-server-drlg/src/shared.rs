//! A read-only value that is either borrowed or shared through an [`Arc`].

use std::{fmt, ops::Deref, sync::Arc};

/// A read-only value a structure either borrows for `'a` or holds a share of. A structure built
/// from shares outlives the value it was built from, so a long-lived game can drop the room set
/// it was generated from once no game uses it; a short-lived check can still lend it a local.
pub enum Shared<'a, T: ?Sized> {
    Borrowed(&'a T),
    Owned(Arc<T>),
}

impl<T: ?Sized> Deref for Shared<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        match self {
            Self::Borrowed(value) => value,
            Self::Owned(value) => value,
        }
    }
}

impl<T: ?Sized> Clone for Shared<'_, T> {
    fn clone(&self) -> Self {
        match self {
            Self::Borrowed(value) => Self::Borrowed(value),
            Self::Owned(value) => Self::Owned(Arc::clone(value)),
        }
    }
}

impl<'a, T: ?Sized> From<&'a T> for Shared<'a, T> {
    fn from(value: &'a T) -> Self {
        Self::Borrowed(value)
    }
}

impl<T: ?Sized> From<Arc<T>> for Shared<'_, T> {
    fn from(value: Arc<T>) -> Self {
        Self::Owned(value)
    }
}

impl<T: ?Sized> From<&Arc<T>> for Shared<'_, T> {
    fn from(value: &Arc<T>) -> Self {
        Self::Owned(Arc::clone(value))
    }
}

impl<T: ?Sized + fmt::Debug> fmt::Debug for Shared<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (**self).fmt(f)
    }
}
