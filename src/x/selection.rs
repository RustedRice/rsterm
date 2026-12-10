//! PRIMARY and CLIPBOARD: owning them for our selection, answering other
//! programs' requests, and pasting theirs. st's `setsel`, `clipcopy`,
//! `selpaste`, `clippaste`, `selnotify`, `propnotify` and `selrequest`.

use std::ffi::{c_int, c_long, c_uchar, c_ulong};
use std::ptr;

use x11::xlib::{self, Atom, Time};

use super::window::X;

/// Our side of the selections.
pub struct Selections {
    /// What we offer as PRIMARY: the last text selected.
    primary: Option<String>,
    /// What we offer as CLIPBOARD.
    clipboard: Option<String>,
    /// What text is asked for and offered as: UTF8_STRING.
    target: Atom,
    /// A paste is coming in pieces (an INCR transfer); true once the first
    /// piece has arrived.
    incr: Option<bool>,
}

/// Text pasted into the terminal, or a piece of it.
#[derive(Debug, PartialEq, Eq)]
pub struct Paste {
    /// Line ends are `\r`, as typed.
    pub data: Vec<u8>,
    /// The paste starts here, or ends: where bracketed paste marks go.
    pub first: bool,
    pub last: bool,
}

impl Selections {
    pub fn new(target: Atom) -> Selections {
        Selections {
            primary: None,
            clipboard: None,
            target,
            incr: None,
        }
    }
}

impl X {
    /// Offers `text` as PRIMARY. False if another program took it in the
    /// meantime, so the selection should be dropped.
    pub fn set_primary(&mut self, text: String, time: Time) -> bool {
        self.sel.primary = Some(text);
        // SAFETY: plain calls on our window.
        unsafe {
            xlib::XSetSelectionOwner(self.dpy, xlib::XA_PRIMARY, self.win, time);
            xlib::XGetSelectionOwner(self.dpy, xlib::XA_PRIMARY) == self.win
        }
    }

    /// Another program took ownership of `selection`: drop our copy.
    pub fn clear_selection(&mut self, selection: Atom) {
        if selection == xlib::XA_PRIMARY {
            self.sel.primary = None;
        } else if selection == self.atoms.clipboard {
            self.sel.clipboard = None;
        }
    }

    /// The `clipboard_copy` shortcut: PRIMARY's text becomes CLIPBOARD's.
    pub fn copy_to_clipboard(&mut self) {
        self.sel.clipboard = self.sel.primary.clone();
        if self.sel.clipboard.is_some() {
            // SAFETY: plain call on our window.
            unsafe {
                xlib::XSetSelectionOwner(
                    self.dpy,
                    self.atoms.clipboard,
                    self.win,
                    xlib::CurrentTime,
                );
            }
        }
    }

    /// Asks for `selection`'s text, which arrives as a `SelectionNotify`.
    pub fn request_paste(&self, clipboard: bool) {
        let selection = if clipboard {
            self.atoms.clipboard
        } else {
            xlib::XA_PRIMARY
        };
        // SAFETY: plain call on our window. The text lands in a property
        // named after the selection.
        unsafe {
            xlib::XConvertSelection(
                self.dpy,
                selection,
                self.sel.target,
                selection,
                self.win,
                xlib::CurrentTime,
            );
        }
    }

    /// The answer to `request_paste`: the text, or the start of an INCR
    /// transfer, which then comes through `property_notify`.
    pub fn selection_notify(&mut self, ev: &xlib::XSelectionEvent) -> Option<Paste> {
        if ev.property == 0 {
            // The owner refused, or there's no owner.
            return None;
        }
        let (kind, data) = self.take_property(ev.property)?;
        if kind == self.atoms.incr {
            // Deleting the property (done in `take_property`, after enabling
            // `PropertyChangeMask`) tells the owner to start sending pieces.
            self.sel.incr = Some(false);
            return None;
        }
        Some(Paste {
            data,
            first: true,
            last: true,
        })
    }

    /// A piece of an INCR transfer. An empty piece ends it.
    pub fn property_notify(&mut self, ev: &xlib::XPropertyEvent) -> Option<Paste> {
        let started = self.sel.incr?;
        if ev.state != xlib::PropertyNewValue
            || (ev.atom != xlib::XA_PRIMARY && ev.atom != self.atoms.clipboard)
        {
            return None;
        }
        let (_, data) = self.take_property(ev.atom)?;
        let last = data.is_empty();
        if last {
            self.sel.incr = None;
            self.set_event_mask(self.event_mask() & !xlib::PropertyChangeMask);
        } else {
            self.sel.incr = Some(true);
        }
        Some(Paste {
            data,
            first: !started,
            last,
        })
    }

    /// Reads and deletes `property` on our window: its type and its text,
    /// with `\n` made `\r`. `None` if it can't be read or isn't 8-bit data.
    fn take_property(&mut self, property: Atom) -> Option<(Atom, Vec<u8>)> {
        let mut out = Vec::new();
        let mut kind = 0;
        let mut offset: c_long = 0;
        loop {
            let (mut format, mut nitems, mut rest) = (0 as c_int, 0 as c_ulong, 0 as c_ulong);
            let mut data: *mut c_uchar = ptr::null_mut();
            // SAFETY: every out-pointer is valid; `data` is Xlib's, freed
            // below, and holds `nitems` 8-bit items when `format` is 8.
            unsafe {
                let failed = xlib::XGetWindowProperty(
                    self.dpy,
                    self.win,
                    property,
                    offset,
                    1 << 16,
                    xlib::False,
                    xlib::AnyPropertyType as Atom,
                    &mut kind,
                    &mut format,
                    &mut nitems,
                    &mut rest,
                    &mut data,
                );
                if failed != 0 {
                    eprintln!("rsterm: can't read the selection");
                    return None;
                }
                if format == 8 && !data.is_null() {
                    out.extend_from_slice(std::slice::from_raw_parts(data, nitems as usize));
                }
                if !data.is_null() {
                    xlib::XFree(data.cast());
                }
            }
            if kind == self.atoms.incr || rest == 0 || nitems == 0 {
                break;
            }
            // In 32-bit units, whatever the format.
            offset += (nitems as c_long * c_long::from(format) / 32).max(1);
        }
        if kind == self.atoms.incr {
            // Listen before deleting: deleting is the go-ahead for the owner
            // to write the first piece.
            self.set_event_mask(self.event_mask() | xlib::PropertyChangeMask);
        }
        // SAFETY: plain call on our window. For INCR, this is the go-ahead.
        unsafe { xlib::XDeleteProperty(self.dpy, self.win, property) };
        // Pasted line ends are typed line ends.
        for b in &mut out {
            if *b == b'\n' {
                *b = b'\r';
            }
        }
        Some((kind, out))
    }

    /// Another program wants one of our selections.
    pub fn selection_request(&self, req: &xlib::XSelectionRequestEvent) {
        let property = if req.property == 0 {
            req.target
        } else {
            req.property
        };
        let mut reply = xlib::XSelectionEvent {
            type_: xlib::SelectionNotify,
            serial: 0,
            send_event: xlib::True,
            display: req.display,
            requestor: req.requestor,
            selection: req.selection,
            target: req.target,
            // Refused, unless filled in below.
            property: 0,
            time: req.time,
        };
        // SAFETY: the property data points at live values for the calls.
        unsafe {
            if req.target == self.atoms.targets {
                let offered = self.sel.target;
                xlib::XChangeProperty(
                    req.display,
                    req.requestor,
                    property,
                    xlib::XA_ATOM,
                    32,
                    xlib::PropModeReplace,
                    (&raw const offered).cast(),
                    1,
                );
                reply.property = property;
            } else if req.target == self.sel.target || req.target == xlib::XA_STRING {
                // Non-ASCII text asked for as STRING comes out as UTF-8
                // anyway, as in st.
                let text = if req.selection == xlib::XA_PRIMARY {
                    self.sel.primary.as_ref()
                } else if req.selection == self.atoms.clipboard {
                    self.sel.clipboard.as_ref()
                } else {
                    eprintln!("rsterm: unhandled selection 0x{:x}", req.selection);
                    None
                };
                if let Some(text) = text {
                    xlib::XChangeProperty(
                        req.display,
                        req.requestor,
                        property,
                        req.target,
                        8,
                        xlib::PropModeReplace,
                        text.as_ptr(),
                        text.len() as c_int,
                    );
                    reply.property = property;
                }
            }
            let mut ev = xlib::XEvent { selection: reply };
            if xlib::XSendEvent(req.display, req.requestor, xlib::True, 0, &mut ev) == 0 {
                eprintln!("rsterm: can't send SelectionNotify");
            }
        }
    }
}
