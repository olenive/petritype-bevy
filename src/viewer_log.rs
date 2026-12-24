//! What the viewer has to tell a person beside what the nets do: the last
//! refusal, which has a line of its own under the status line until the
//! next press of a control that drives the net, or a click on it.
//!
//! [`ViewerLog`] is headless: whatever meets a refusal hands it over here,
//! and [`log_window`](crate::log_window) draws the line.

use bevy::prelude::*;

use crate::marked::Said;

/// The last refusal, as the line under the status line says it: a press, a
/// write, a launch or an advance the net refused, or a firing a press made
/// that failed, each with every reason it has. It stands until the next
/// press of a control that drives the net, or a click on the line.
///
/// A refusal of a net in process that says why a transition cannot launch
/// is composed from its fields, with the library's words on the hover; any
/// other is in the words it came in.
#[derive(Resource, Debug, Default)]
pub struct ViewerLog {
    /// The refusal the line says, and that line as text.
    refusal: Option<(Said, String)>,
}

impl ViewerLog {
    /// What the line under the status line says: the last refusal, `Change:
    /// Change is not enabled: no binding`, a control's label before it where
    /// a press of one met it; `None` once a control was pressed since, or
    /// the line clicked.
    pub fn refusal(&self) -> Option<&str> {
        self.refusal.as_ref().map(|(_, text)| text.as_str())
    }

    /// The same, as the line draws it.
    pub(crate) fn refusal_said(&self) -> Option<&Said> {
        self.refusal.as_ref().map(|(said, _)| said)
    }

    /// Tells a refusal, in place of the last.
    pub(crate) fn refuse(&mut self, said: impl Into<Said>) {
        let said = said.into();
        let text = said.line.text();
        self.refusal = Some((said, text));
    }

    /// The next press of a control, or a click on the line: the line goes.
    /// The resource counts as changed only where there was one.
    pub(crate) fn clear_refusal(log: &mut ResMut<Self>) {
        if log.refusal.is_some() {
            log.refusal = None;
        }
    }
}
