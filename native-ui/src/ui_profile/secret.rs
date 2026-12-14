//! Linux-owned sensitive buffers. Wipe their allocation with explicit_bzero
//! on clear/drop; this does not erase copies held by other components.
use std::fmt;
use std::ops::{Deref, DerefMut};

pub(super) trait Erase {
    fn wipe(&mut self);
}

impl Erase for Vec<u8> {
    fn wipe(&mut self) {
        if self.capacity() != 0 {
            // SAFETY: the entire capacity is a writable owned byte allocation.
            // explicit_bzero writes zero bytes without reading uninitialized data.
            unsafe { libc::explicit_bzero(self.as_mut_ptr().cast(), self.capacity()) };
        }
        self.clear();
    }
}

impl Erase for String {
    fn wipe(&mut self) {
        // SAFETY: erasure produces valid UTF-8 and leaves the vector empty.
        unsafe { self.as_mut_vec().wipe() };
    }
}

impl<const N: usize> Erase for [u8; N] {
    fn wipe(&mut self) {
        // SAFETY: the array owns N writable initialized bytes.
        unsafe { libc::explicit_bzero(self.as_mut_ptr().cast(), N) };
    }
}

#[derive(Default)]
pub(super) struct Secret<T: Erase>(T);

impl<T: Erase> Secret<T> {
    pub(super) fn new(value: T) -> Self {
        Self(value)
    }
    pub(super) fn wipe(&mut self) {
        self.0.wipe();
    }
}
impl<T: Erase> Deref for Secret<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}
impl<T: Erase> DerefMut for Secret<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}
impl<T: Erase> Drop for Secret<T> {
    fn drop(&mut self) {
        self.wipe();
    }
}
impl<T: Erase> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn drop_wipes_owned_allocation_before_release() {
        use std::cell::Cell;
        struct Observed<'a> {
            bytes: Vec<u8>,
            erased_before_release: &'a Cell<bool>,
        }
        impl Erase for Observed<'_> {
            fn wipe(&mut self) {
                self.bytes.wipe();
            }
        }
        impl Drop for Observed<'_> {
            fn drop(&mut self) {
                assert!(self.bytes.is_empty(), "Secret must erase before inner Drop");
                // SAFETY: Erase for Vec has initialized all retained capacity
                // with zeros; the allocation is still owned by this value.
                let bytes = unsafe {
                    std::slice::from_raw_parts(self.bytes.as_ptr(), self.bytes.capacity())
                };
                assert!(bytes.iter().all(|&b| b == 0));
                self.erased_before_release.set(true);
            }
        }
        let erased = Cell::new(false);
        let mut bytes = vec![0xa5; 64];
        bytes.truncate(16); // also verify bytes outside the logical length
        let secret = Secret::new(Observed {
            bytes,
            erased_before_release: &erased,
        });
        drop(secret);
        assert!(erased.get());
    }
    #[test]
    fn explicit_clear_erases_owned_capacity_and_redacts_debug() {
        let mut text = Secret::new(String::with_capacity(64));
        text.push_str("fixture-only");
        assert_eq!(format!("{text:?}"), "Secret([redacted])");
        let capacity = text.capacity();
        text.wipe();
        assert!(text.is_empty());
        // SAFETY: wipe initialized every byte of the retained allocation.
        let bytes = unsafe { std::slice::from_raw_parts(text.as_ptr(), capacity) };
        assert!(bytes.iter().all(|&b| b == 0));
        let mut bytes = Secret::new([7; 16]);
        bytes.wipe();
        assert_eq!(*bytes, [0; 16]);
    }
}
