//! OSC 8 hyperlinks: text a program marks as a link to a URI, such as
//! cargo's "Finished `dev` profile" or `ls --hyperlink`'s file names.
//!
//! `OSC 8 ; params ; URI ST` sets the pen's link and an empty URI ends it.
//! Every cell written meanwhile keeps the link's number, which stands for
//! its URI in a table here. Numbers start at 1; 0 is no link.
//!
//! As the spec says, each `OSC 8` starts a new link, unless it gives an
//! `id=` param that's been given before with the same URI: then it goes on
//! with that one, so a link a program draws in pieces is still one link.
//!
//! Cells don't let go of their numbers: when the table is full, or holds
//! too many bytes, every cell is looked at and the numbers none of them use
//! are freed.

use std::collections::HashMap;

use super::{Term, warn};

/// Longer URIs are refused, as in VTE.
const MAX_URI: usize = 2083;

/// Bytes of URIs held before freeing the unused ones. After that, twice
/// what's still in use, so the sweep through every cell stays rare.
const SWEEP_BYTES: usize = 1 << 20;

#[derive(Debug, Default)]
pub(super) struct Links {
    /// Link `n`'s `id` param and URI are at `n - 1`; `None` once freed.
    table: Vec<Option<(Option<String>, String)>>,
    /// The links given an `id`, by id and URI.
    ids: HashMap<(String, String), u16>,
    /// Freed numbers, to use again.
    free: Vec<u16>,
    /// The bytes of the URIs held.
    bytes: usize,
    /// Over this many bytes, the next new link first frees unused ones.
    sweep_at: usize,
}

impl Links {
    /// Link `n`'s URI.
    pub(super) fn uri(&self, n: u16) -> Option<&str> {
        let i = usize::from(n).checked_sub(1)?;
        self.table.get(i)?.as_ref().map(|(_, uri)| uri.as_str())
    }

    /// A number for a new link, or for the one already given `id` and
    /// `uri`; `None` when every number is taken.
    fn add(&mut self, id: Option<&str>, uri: &str) -> Option<u16> {
        let key = id.map(|id| (id.to_owned(), uri.to_owned()));
        if let Some(&n) = key.as_ref().and_then(|k| self.ids.get(k)) {
            return Some(n);
        }
        let n = match self.free.pop() {
            Some(n) => n,
            None => u16::try_from(self.table.len() + 1).ok()?,
        };
        let entry = Some((id.map(str::to_owned), uri.to_owned()));
        let i = usize::from(n) - 1;
        if i == self.table.len() {
            self.table.push(entry);
        } else {
            self.table[i] = entry;
        }
        if let Some(key) = key {
            self.ids.insert(key, n);
        }
        self.bytes += uri.len();
        Some(n)
    }

    /// It's time to free the links no cell uses.
    fn should_sweep(&self) -> bool {
        self.bytes >= self.sweep_at.max(SWEEP_BYTES)
            || (self.free.is_empty() && self.table.len() >= usize::from(u16::MAX))
    }

    /// Frees every link `used` (by number) says isn't.
    fn sweep(&mut self, used: &[bool]) {
        for (i, slot) in self.table.iter_mut().enumerate() {
            if used[i + 1] {
                continue;
            }
            if let Some((id, uri)) = slot.take() {
                self.bytes -= uri.len();
                if let Some(id) = id {
                    self.ids.remove(&(id, uri));
                }
                self.free.push((i + 1) as u16);
            }
        }
        self.sweep_at = 2 * self.bytes;
    }
}

impl Term {
    /// OSC 8: `params` and `uri` are what came after `8;`. An empty `uri`
    /// ends the link.
    pub(super) fn set_link(&mut self, params: &[u8], uri: &[u8]) {
        self.c.pen.link = 0;
        if uri.is_empty() {
            return;
        }
        let Some(uri) = std::str::from_utf8(uri).ok().filter(|u| valid_uri(u)) else {
            let shown = String::from_utf8_lossy(&uri[..uri.len().min(100)]);
            return warn(format_args!("bad hyperlink URI: {shown}"));
        };
        let id = params
            .split(|&b| b == b':')
            .find_map(|p| p.strip_prefix(b"id="))
            .map(String::from_utf8_lossy);
        if self.links.should_sweep() {
            let used = self.links_used();
            self.links.sweep(&used);
        }
        match self.links.add(id.as_deref(), uri) {
            Some(n) => self.c.pen.link = n,
            None => warn(format_args!("too many hyperlinks; {uri} isn't one")),
        }
    }

    /// Which link numbers are in use, by the screens, history and cursors
    /// (the pen and the saved ones).
    fn links_used(&self) -> Vec<bool> {
        let mut used = vec![false; self.links.table.len() + 1];
        for cell in self.cells() {
            used[usize::from(cell.link)] = true;
        }
        for c in [&self.c, &self.saved[0], &self.saved[1]] {
            used[usize::from(c.pen.link)] = true;
        }
        used
    }
}

/// A URI a link may have: not too long, and starting with a scheme, so the
/// opener can't take it for an option.
fn valid_uri(uri: &str) -> bool {
    let Some((scheme, _)) = uri.split_once(':') else {
        return false;
    };
    uri.len() <= MAX_URI
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_need_a_scheme() {
        assert!(valid_uri("https://a.example/"));
        assert!(valid_uri("file:///tmp/x"));
        assert!(valid_uri("git+ssh://h/r"));
        assert!(!valid_uri("--help"));
        assert!(!valid_uri("/tmp/x"));
        assert!(!valid_uri("1http://a"));
        assert!(!valid_uri(&format!("https://{}", "a".repeat(MAX_URI))));
    }

    #[test]
    fn ids_join_links_and_freed_numbers_are_reused() {
        let mut l = Links::default();
        let a = l.add(Some("x"), "https://a").unwrap();
        assert_eq!(l.add(Some("x"), "https://a"), Some(a));
        // A different URI, or no id, is a different link.
        let b = l.add(Some("x"), "https://b").unwrap();
        let c = l.add(None, "https://a").unwrap();
        assert_ne!(l.add(None, "https://a"), Some(c));
        assert!(a != b && b != c && a != c);
        assert_eq!(l.uri(b), Some("https://b"));
        assert_eq!(l.uri(0), None);

        let mut used = vec![false; l.table.len() + 1];
        used[usize::from(b)] = true;
        l.sweep(&used);
        assert_eq!((l.uri(a), l.uri(b)), (None, Some("https://b")));
        assert_eq!(l.bytes, "https://b".len());
        // The freed id is forgotten too.
        let d = l.add(Some("x"), "https://a").unwrap();
        assert!(d <= 4 && d != b);
        assert_eq!(l.uri(d), Some("https://a"));
    }
}
