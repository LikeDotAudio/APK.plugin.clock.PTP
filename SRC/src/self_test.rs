// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The self test of the ptp crate: the clock identity still shows correctly, and still maps back to a MAC.
//!
//! Why a separate file: the self test is one job. The contract in `apkaudio_contracts::self_test` sets the two
//! inputs, the withdrawal that they do and the words that the answer can use. This file only sets the checks that
//! this crate can make about itself. The runner (bin/apk-ptp.rs, through `lib = apkaudio_ptp`) calls `self_test`.
//!
//! WHY THE TEST IS A FUNCTION AND NOT A BUS LOOP
//!
//! The check does not own the bus. Since PLAN-3316.01, the plugin's own container answers `selftest_run` for this
//! module through apk-plugin-runner (DISCOVERY.Engine/SRC/RUNNER). The runner calls the function below. A function
//! can run from the runner, from `cargo test`, and from a person at a terminal. None of the three needs a broker.
//! PLAN-459.01.
//!
//! WHAT A CHECK IN THIS FILE CAN DO
//!
//! At [`Depth::Own`], a check must not go out of the process: no socket, no file other than the files compiled in,
//! no clock that it does not control. A check that goes to the host or the network is [`Depth::Device`]. The
//! contract records such a check as `skipped` when the run did not ask for it. Thus a check at the wrong depth is
//! found, and it does not run without the request.

use apkaudio_contracts::self_test::{Check, Depth, Report};

/// The topic segment of this crate: the `{proto}` in `APK.audio/System/Protocols/{proto}/…`, and the name of its
/// report.
///
/// Why: the runner files the report under this name. It must agree with the section in `config.ini`; the check
/// `config_section_still_names_this_module` below makes sure of that.
pub const MODULE: &str = "ptp";

/// The `config.ini` of this crate, compiled into the binary.
///
/// Why: a self test must not depend on the directory from which it starts. The plugin image holds binaries, not this
/// source tree. A check that passes at a terminal and fails in the container is worse than no check.
pub(crate) const CONFIGURATION_FILE_TEXT: &str = include_str!("../config.ini");

/// Runs each check that this crate can make about itself at `depth`, and gives the report.
///
/// Why: the runner calls this when the bus asks for `selftest_run`. `cargo test` calls it too.
pub fn self_test(depth: Depth) -> Report {
    let mut report = Report::new(MODULE, depth);

    // Each crate answers these two checks. The first proves that this crate can address its own mailbox. The second
    // proves that the name of the mailbox is the name under which the configuration walk publishes the crate.
    report.record(Check::from_result(
        "landing_spots_build",
        Depth::Own,
        "both inputs and all three readbacks address a legal topic",
        landing_spots(),
    ));
    report.record(Check::from_result(
        "config_section_still_names_this_module",
        Depth::Own,
        "config.ini declares this module under the name the bus knows it by",
        configuration_declares_module(),
    ));

    // The EUI-64 map, in the two directions. If a clock id shows one way and maps back to a different MAC, one
    // grandmaster shows as two rows.
    const CLOCK_ID: [u8; 8] = [0x00, 0x1D, 0xC1, 0xFF, 0xFE, 0x11, 0x22, 0x33];
    report.record(Check::from_result(
        "clock_id_renders",
        Depth::Own,
        "8 octets render as a colon-joined id",
        {
            let rendered = crate::message::format_clock_id(&CLOCK_ID);
            if rendered.matches(':').count() == 7 {
                Ok(())
            } else {
                Err(format!("{rendered:?} is not an 8-octet clock id"))
            }
        },
    ));
    report.record(Check::from_result(
        "clock_id_maps_back_to_its_mac",
        Depth::Own,
        "the EUI-64 middle is dropped and 6 octets come back",
        match crate::message::clock_id_to_mac(&CLOCK_ID) {
            Some(mac) if mac == [0x00, 0x1D, 0xC1, 0x11, 0x22, 0x33] => Ok(()),
            Some(mac) => Err(format!("mapped to {mac:02x?}")),
            None => Err("the EUI-64 mapping refused a well-formed id".to_string()),
        },
    ));
    report.record(Check::from_result(
        "the_parser_refuses_a_runt",
        Depth::Own,
        "a 4-byte payload is an error, not a message",
        if crate::message::parse(&[0x00, 0x02, 0x00, 0x2C], crate::message::Variant::V2Udp).is_err()
        {
            Ok(())
        } else {
            Err("a 4-byte payload parsed as a PTP message")
        },
    ));

    report
}

/// Builds the four self-test topics. An error means that the module name is no longer a correct topic segment.
///
/// Why: such a name disconnects this crate from its own mailbox, and nothing else shows the failure.
fn landing_spots() -> Result<(), String> {
    use apkaudio_contracts::self_test as self_test_contract;
    self_test_contract::engage_topic(MODULE).map_err(|error| format!("{error:?}"))?;
    self_test_contract::run_topic(MODULE).map_err(|error| format!("{error:?}"))?;
    apkaudio_contracts::baremetal_io::module_incoming(MODULE, self_test_contract::LEAF_RESULT)
        .map_err(|error| format!("{error:?}"))?;
    apkaudio_contracts::baremetal_io::module_incoming(MODULE, self_test_contract::LEAF_REPORT)
        .map_err(|error| format!("{error:?}"))?;
    Ok(())
}

/// Tells if `config.ini` has the section `[ptp]`.
///
/// Why: apk-plugin-runner publishes the compiled-in `config.ini` of this crate, retained, under the name of the
/// section (`publish_config` in DISCOVERY.Engine/SRC/RUNNER/src/lib.rs). If the section gets a new name and the crate
/// does not, the configuration goes on the bus under a name that nothing reads. Each display then keeps the last
/// good copy, and nothing shows the failure.
fn configuration_declares_module() -> Result<(), String> {
    let wanted = format!("[{MODULE}]");
    if CONFIGURATION_FILE_TEXT
        .lines()
        .any(|line| line.trim() == wanted)
    {
        Ok(())
    } else {
        Err(format!("config.ini does not declare {wanted}"))
    }
}

/// Runs the same self test across a workspace boundary: a depth word in, JSON (JavaScript Object Notation) out.
///
/// Why: the supervisor that collects the reports is in the `Core` workspace. That workspace has its OWN lockfile and
/// shares one `target/` with this workspace. A `Report` is the same type on the two sides only while the two locks
/// agree on each crate below `apkaudio-contracts`. When they do not agree, the compiler error names neither the
/// lockfile nor the workspace. Thus the boundary is a serialization boundary, and this function is the only door
/// through it: only `&str` and `String` go across.
pub fn self_test_json(depth_word: &str) -> String {
    apkaudio_contracts::self_test::run_as_json(MODULE, depth_word, self_test)
}

#[cfg(test)]
mod tests {
    use super::*;
    use apkaudio_contracts::self_test::Verdict;

    /// The self test passes on the crate that it is part of. If this test fails, the crate is broken. That is the
    /// purpose of the self test.
    #[test]
    fn the_self_test_passes_against_this_build() {
        let report = self_test(Depth::Own);
        assert_eq!(report.verdict(), Verdict::Pass, "{}", report.headline());
    }

    /// A run that did not ask for the hardware does not touch it. Each check at `Depth::Device` comes back
    /// `skipped`. The contract does this, not this crate.
    #[test]
    fn a_self_depth_run_reaches_no_hardware() {
        let report = self_test(Depth::Own);
        for check in report.checks() {
            if check.depth == Depth::Device {
                assert_eq!(
                    check.outcome,
                    apkaudio_contracts::self_test::Outcome::Skipped,
                    "{} ran at self depth",
                    check.name
                );
            }
        }
    }

    /// The name of the report of this crate is the name that the bus knows. If a crate reports under a name that
    /// nothing subscribes to, its self test passes and nobody sees it.
    #[test]
    fn the_module_name_is_a_legal_topic_segment() {
        assert!(apkaudio_contracts::topics::is_segment(MODULE));
        assert_eq!(landing_spots(), Ok(()));
    }

    /// The supervisor's door gives the same answer as the typed function. A second entry point can give a second
    /// answer to one question. Thus this test ties the two together.
    #[test]
    fn the_json_door_answers_what_the_typed_one_does() {
        let typed = self_test(Depth::Own);
        let parsed = apkaudio_contracts::self_test::Report::from_json(&self_test_json("self"))
            .expect("the door emits a report this crate can read back");
        assert_eq!(parsed.verdict(), typed.verdict());
        assert_eq!(parsed.counts(), typed.counts());
        assert_eq!(parsed.headline(), typed.headline());
    }
}
