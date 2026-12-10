//! Clickable URLs, as st's clickurl-nocontrol patch finds them: from
//! `http://` or `https://` on through the characters a URL is made of.
//! Unlike the patch, a URL goes on across wrapped rows, and only the one
//! under the pointer is underlined.
//!
//! A URL's place is kept in line numbers (see `scrollback`), like the
//! selection's.
//!
//! Text a program made a hyperlink (see `hyperlink`) is clickable too, and
//! goes before any URL in it: the link's URI is what opens.

use super::{Attr, Term};

const PREFIXES: [&str; 2] = ["http://", "https://"];

/// The patch's `urlchars`: letters, digits and `-._~:/?#@!$&'*+,;=%`.
fn url_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "-._~:/?#@!$&'*+,;=%".contains(c)
}

/// Ends a sentence more often than a URL: left off the end.
fn trailing_punctuation(c: char) -> bool {
    ".,;:!?'".contains(c)
}

/// How far either way from the pointer a wrapped line is searched, in
/// cells: a URL is never this long, and a huge wrapped line costs nothing
/// per pointer move.
const REACH: usize = 4096;

/// A URL's first and last cell, as (line, column).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Span {
    first: (i64, usize),
    last: (i64, usize),
}

impl Span {
    fn contains(&self, at: (i64, usize)) -> bool {
        self.first <= at && at <= self.last
    }
}

/// What's underlined under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hover {
    /// A URL in the text.
    Text(Span),
    /// A hyperlink, by number: every cell of it, wherever it is.
    Link(u16),
}

impl Term {
    /// The URL or hyperlink URI through cell `(col, row)` of the view.
    pub fn url_at(&self, col: usize, row: usize) -> Option<String> {
        self.link_through((self.view_top() + row as i64, col))
            .map(|(_, url)| url)
    }

    /// Underlines the URL or hyperlink through cell `(col, row)` of the
    /// view, or none. Asked again on every draw, so it follows what's on
    /// screen.
    pub fn hover_url(&mut self, at: Option<(usize, usize)>) {
        let hover = at
            .and_then(|(col, row)| self.link_through((self.view_top() + row as i64, col)))
            .map(|(hover, _)| hover);
        if hover == self.hover {
            return;
        }
        for h in [self.hover, hover].into_iter().flatten() {
            match h {
                Hover::Text(s) => self.dirty_lines(s.first.0, s.last.0),
                Hover::Link(_) => self.redraw(),
            }
        }
        self.hover = hover;
    }

    /// Something under the pointer is underlined: a click opens it.
    pub fn url_hovering(&self) -> bool {
        self.hover.is_some()
    }

    /// The cell at `(x, y)` of the view is part of the hovered URL.
    pub fn url_hovered(&self, x: usize, y: usize) -> bool {
        match self.hover {
            Some(Hover::Text(s)) => s.contains((self.view_top() + y as i64, x)),
            Some(Hover::Link(n)) => self.row(y)[x].link == n,
            None => false,
        }
    }

    /// The hyperlink through `at`, else the URL in the text.
    fn link_through(&self, at: (i64, usize)) -> Option<(Hover, String)> {
        match self.line(at.0)?.get(at.1)?.link {
            0 => self
                .url_through(at)
                .map(|(span, url)| (Hover::Text(span), url)),
            n => {
                let uri = self
                    .links
                    .uri(n)
                    .expect("cells only hold links in the table");
                Some((Hover::Link(n), uri.to_owned()))
            }
        }
    }

    /// The URL through `at`, and where it is.
    fn url_through(&self, at: (i64, usize)) -> Option<(Span, String)> {
        let cells = self.wrapped_line_around(at);
        let i = cells.iter().position(|&(_, p)| p == at)?;
        let chars: Vec<char> = cells.iter().map(|&(c, _)| c).collect();
        // The first URL to reach `i`; one inside another is part of it.
        (0..=i).find_map(|start| {
            let rest = &chars[start..];
            if !PREFIXES
                .iter()
                .any(|p| rest.iter().copied().take(p.len()).eq(p.chars()))
            {
                return None;
            }
            let mut end = start + rest.iter().take_while(|&&c| url_char(c)).count();
            while trailing_punctuation(chars[end - 1]) {
                end -= 1;
            }
            (i < end).then(|| {
                let span = Span {
                    first: cells[start].1,
                    last: cells[end - 1].1,
                };
                (span, chars[start..end].iter().collect())
            })
        })
    }

    /// The characters of the line through `at`, wrapped rows joined, each
    /// with its (line, column), at most `REACH` cells either side of `at`.
    /// The second halves of wide characters are left out.
    fn wrapped_line_around(&self, at: (i64, usize)) -> Vec<(char, (i64, usize))> {
        let wraps = |n: i64| {
            self.line(n)
                .and_then(|r| r.last())
                .is_some_and(|c| c.attr.contains(Attr::WRAP))
        };
        let reach = REACH.div_ceil(self.cols) as i64;
        let mut first = at.0;
        while at.0 - first < reach && wraps(first - 1) {
            first -= 1;
        }
        let mut last = at.0;
        while last - at.0 < reach && wraps(last) {
            last += 1;
        }
        let mut cells = Vec::new();
        for n in first..=last {
            let Some(row) = self.line(n) else {
                break;
            };
            cells.extend(
                row.iter()
                    .enumerate()
                    .filter(|(_, c)| !c.attr.contains(Attr::WDUMMY))
                    .map(|(x, c)| (c.c, (n, x))),
            );
        }
        cells
    }
}
