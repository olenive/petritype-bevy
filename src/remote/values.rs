//! What a token's full value, read with `get_token`, is a value of (DESIGN
//! §3.3): which changes heard of the token it already holds, and so whether
//! it may be shown.
//!
//! An answer to `get_token` says the marking stamp of the net the token is
//! in, and of each net the token holds (protocol §6.5, §12.2), whose states
//! the value has in it (§12.5). So every change that is told with one of
//! those stamps is in the value or not by the stamps alone, whatever order
//! the answer and the change came in. A change of a net deeper inside is
//! told with that net's own stamp, which the answer does not give.

use std::collections::BTreeMap;

use super::TokenValue;
use super::wire::NetRef;

/// The marking stamps a value was read at.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AsOf {
    /// The stamp of the net the token is in.
    pub(crate) stamp: u64,
    /// The stamp of each net the token holds, by nested id.
    pub(crate) nets: BTreeMap<String, u64>,
}

impl AsOf {
    /// The stamps an answer gives: of the token's net, and of `nets`, those
    /// it lists the token holding.
    pub(crate) fn of(stamp: u64, nets: Option<&[NetRef]>) -> Self {
        AsOf {
            stamp,
            nets: nets
                .into_iter()
                .flatten()
                .map(|net| (net.nested_id.clone(), net.marking_stamp))
                .collect(),
        }
    }

    /// Whether the value has `change` in it. A net the answer does not list
    /// is not the token's: it went with a change of the token itself, told
    /// besides, or comes with one.
    fn reflects(&self, change: &Change) -> bool {
        match change {
            Change::Own(stamp) => *stamp <= self.stamp,
            Change::Net(nested_id, stamp) => {
                self.nets.get(nested_id).is_none_or(|held| stamp <= held)
            }
            Change::Unordered => false,
        }
    }
}

/// A change heard of a token, which its value may hold already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Change {
    /// The token itself, by the line that brought its net to this stamp.
    Own(u64),
    /// A net the token holds, by nested id, by the line that brought that
    /// net to this stamp.
    Net(String, u64),
    /// One no stamp of an answer orders: of a net deeper inside, or among
    /// lines not heard.
    Unordered,
}

/// The changes heard of a token while a read of it is in the air: of each
/// kind the latest, which its answer must hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Heard {
    own: Option<u64>,
    nets: BTreeMap<String, u64>,
    unordered: bool,
}

impl Heard {
    /// Notes `change`.
    pub(crate) fn note(&mut self, change: &Change) {
        match change {
            Change::Own(stamp) => self.own = self.own.max(Some(*stamp)),
            Change::Net(nested_id, stamp) => {
                let held = self.nets.entry(nested_id.clone()).or_default();
                *held = (*held).max(*stamp);
            }
            Change::Unordered => self.unordered = true,
        }
    }

    /// Whether anything was heard, so that an answer that gives no stamp, a
    /// refusal, may be of the token before it.
    pub(crate) fn anything(&self) -> bool {
        *self != Heard::default()
    }

    /// Whether an answer read at `as_of` holds every change heard.
    pub(crate) fn is_in(&self, as_of: &AsOf) -> bool {
        !self.unordered
            && self
                .own
                .is_none_or(|stamp| as_of.reflects(&Change::Own(stamp)))
            && self
                .nets
                .iter()
                .all(|(id, &stamp)| as_of.reflects(&Change::Net(id.clone(), stamp)))
    }
}

/// A token's full value, as an answer to `get_token` gave it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ReadValue {
    pub(crate) value: TokenValue,
    /// The stamps it was read at.
    pub(crate) as_of: AsOf,
}

impl ReadValue {
    /// Whether it holds `change`, and so is still the token's.
    pub(crate) fn holds(&self, change: &Change) -> bool {
        self.as_of.reflects(change)
    }
}
