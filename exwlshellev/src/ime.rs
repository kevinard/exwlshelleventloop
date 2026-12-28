//! What each surface asks of the input method.
//!
//! The compositor moves text input between surfaces with keyboard focus. Every surface
//! keeps its own request, so a text field in one never enables the input method for
//! another, and a surface without one never turns it off for the surface that has focus.
use crate::{ImePurpose, ZwpTextInputV3Ext};
use std::collections::HashMap;
use std::hash::Hash;
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::ZwpTextInputV3;

/// The cursor area in surface coordinates: x, y, width, height.
pub(crate) type CursorArea = (i32, i32, i32, i32);

/// A surface's request. It is kept while the surface has no focus, because a text input
/// forgets its state when it leaves a surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ImeRequest {
    allowed: bool,
    purpose: ImePurpose,
    cursor_area: Option<CursorArea>,
}

impl Default for ImeRequest {
    fn default() -> Self {
        Self {
            allowed: false,
            purpose: ImePurpose::Normal,
            cursor_area: None,
        }
    }
}

/// A seat's text input.
pub(crate) trait TextInput: Clone + PartialEq {
    /// Turn the input method on for `request`.
    fn enable(&self, request: &ImeRequest);
    /// Send a changed `request` while the input method is on.
    fn update(&self, request: &ImeRequest);
    fn disable(&self);
}

impl TextInput for ZwpTextInputV3 {
    fn enable(&self, request: &ImeRequest) {
        ZwpTextInputV3::enable(self);
        self.update(request);
    }

    fn update(&self, request: &ImeRequest) {
        self.set_content_type_by_purpose(request.purpose);
        if let Some((x, y, width, height)) = request.cursor_area {
            self.set_cursor_rectangle(x, y, width, height);
        }
        self.commit();
    }

    fn disable(&self) {
        ZwpTextInputV3::disable(self);
        self.commit();
    }
}

/// The requests of all surfaces, and the text inputs on them.
#[derive(Debug)]
pub(crate) struct Ime<I, S> {
    requests: HashMap<S, ImeRequest>,
    /// Each seat's text input with the surface it entered.
    focused: Vec<(I, S)>,
}

impl<I, S> Default for Ime<I, S> {
    fn default() -> Self {
        Self {
            requests: HashMap::new(),
            focused: Vec::new(),
        }
    }
}

impl<I: TextInput, S: Copy + Eq + Hash> Ime<I, S> {
    pub fn allowed(&self, surface: S) -> bool {
        (self.requests.get(&surface)).is_some_and(|request| request.allowed)
    }

    pub fn set_allowed(&mut self, surface: S, allowed: bool) {
        let request = self.requests.entry(surface).or_default();
        request.allowed = allowed;
        for (input, _) in self.focused.iter().filter(|(_, on)| *on == surface) {
            if allowed {
                input.enable(request);
            } else {
                input.disable();
            }
        }
    }

    pub fn set_purpose(&mut self, surface: S, purpose: ImePurpose) {
        self.change(surface, |request| request.purpose = purpose);
    }

    pub fn set_cursor_area(&mut self, surface: S, area: CursorArea) {
        self.change(surface, |request| request.cursor_area = Some(area));
    }

    fn change(&mut self, surface: S, change: impl FnOnce(&mut ImeRequest)) {
        let request = self.requests.entry(surface).or_default();
        let before = *request;
        change(request);
        if *request == before || !request.allowed {
            return;
        }
        for (input, _) in self.focused.iter().filter(|(_, on)| *on == surface) {
            input.update(request);
        }
    }

    /// `input` entered `surface`. Returns whether the input method is on there.
    pub fn enter(&mut self, input: &I, surface: S) -> bool {
        self.focused.retain(|(other, _)| other != input);
        self.focused.push((input.clone(), surface));
        let request = self.requests.get(&surface).filter(|r| r.allowed);
        if let Some(request) = request {
            input.enable(request);
        }
        request.is_some()
    }

    /// `input` left the surface it was on.
    pub fn leave(&mut self, input: &I) {
        self.focused.retain(|(other, _)| other != input);
        input.disable();
    }

    /// Forget a closed surface. Its text input still gets a leave.
    pub fn forget(&mut self, surface: S) {
        self.requests.remove(&surface);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Sent {
        Enable(ImePurpose),
        Update(ImePurpose, Option<CursorArea>),
        Disable,
    }

    /// Records what the compositor would receive.
    #[derive(Debug, Clone, Default)]
    struct Recorder(Rc<RefCell<Vec<Sent>>>);

    impl Recorder {
        fn take(&self) -> Vec<Sent> {
            self.0.take()
        }
    }

    impl PartialEq for Recorder {
        fn eq(&self, other: &Self) -> bool {
            Rc::ptr_eq(&self.0, &other.0)
        }
    }

    impl TextInput for Recorder {
        fn enable(&self, request: &ImeRequest) {
            self.0.borrow_mut().push(Sent::Enable(request.purpose));
        }

        fn update(&self, request: &ImeRequest) {
            (self.0.borrow_mut()).push(Sent::Update(request.purpose, request.cursor_area));
        }

        fn disable(&self) {
            self.0.borrow_mut().push(Sent::Disable);
        }
    }

    const LAUNCHER: u8 = 1;
    const BAR: u8 = 2;

    #[test]
    fn a_text_field_enables_the_input_method_on_its_own_surface_only() {
        let mut ime = Ime::default();
        let input = Recorder::default();
        ime.set_allowed(LAUNCHER, true);

        assert!(!ime.enter(&input, BAR));
        assert_eq!(input.take(), []);
        ime.leave(&input);
        input.take();

        assert!(ime.enter(&input, LAUNCHER));
        assert_eq!(input.take(), [Sent::Enable(ImePurpose::Normal)]);
        // Another surface losing its text field does not reach this one.
        ime.set_allowed(BAR, false);
        ime.set_purpose(BAR, ImePurpose::Password);
        assert_eq!(input.take(), []);
    }

    #[test]
    fn a_surface_gets_its_request_back_with_focus() {
        let mut ime = Ime::default();
        let input = Recorder::default();
        ime.enter(&input, LAUNCHER);
        ime.set_allowed(LAUNCHER, true);
        ime.set_purpose(LAUNCHER, ImePurpose::Password);
        ime.set_cursor_area(LAUNCHER, (1, 2, 3, 4));
        // Nothing changed, nothing to send.
        ime.set_purpose(LAUNCHER, ImePurpose::Password);
        assert_eq!(
            input.take(),
            [
                Sent::Enable(ImePurpose::Normal),
                Sent::Update(ImePurpose::Password, None),
                Sent::Update(ImePurpose::Password, Some((1, 2, 3, 4))),
            ]
        );

        ime.leave(&input);
        assert_eq!(input.take(), [Sent::Disable]);
        assert!(ime.enter(&input, LAUNCHER));
        assert_eq!(input.take(), [Sent::Enable(ImePurpose::Password)]);
    }

    #[test]
    fn a_closed_surface_leaves_nothing_behind() {
        let mut ime = Ime::default();
        let input = Recorder::default();
        ime.set_allowed(LAUNCHER, true);
        ime.enter(&input, LAUNCHER);
        ime.forget(LAUNCHER);
        input.take();

        assert!(!ime.allowed(LAUNCHER));
        assert!(!ime.enter(&input, BAR));
        assert_eq!(input.take(), []);
    }
}
