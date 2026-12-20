// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! PTPv2 / gPTP (Precision Time Protocol version 2 / generalized PTP) message parsing: IEEE 1588-2008 and IEEE 802.1AS.
//!
//! Why a separate file: this module keeps the path by which each other module here (and the `ptp-monitor` binary)
//! names the parser. The parser is the shared AoIP reader `apkaudio_ravenna::ptp` (PLUGIN.RAVENNA, taken with
//! `default-features = false`). This monitor and the user-space slave of PLUGIN.AES67 both read PTP with this one
//! implementation. Thus a correction to how a header or an Announce is read gets to both.
//! PTPv1 uses the same wire but a different header. It stays in [`crate::version_1`].
pub use apkaudio_ravenna::ptp::*;
