// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The agent's settings from the `[ptp]` section of `config.ini` (the configuration file).
//!
//! Why a separate file: reading and checking the configuration is one job, apart from the publication
//! (agent.rs). agent.rs calls `Settings::from_configuration_text` one time at start.

use std::time::Duration;

/// The values that the `[ptp]` section of `config.ini` sets. The agent reads them one time at start (RP-14: the
/// intervals are configuration, not source code).
///
/// Why: `run_listen_agent` (agent.rs) uses them for the heartbeat, the first flush and the removal of silent clocks.
///
/// * `heartbeat` (`heartbeat_s`): how often the agent publishes the full picture again. Nothing is retained. Thus this
///   is not a refresh of a stored value: it is the only time that a value exists. It is also the `intervalMs` that
///   each `AgentCounters` sample declares. The two come from the same field, so that the agent cannot declare an
///   interval that it does not keep.
/// * `first_flush` (`first_flush_s`): the time before the FIRST flush. It is shorter than the heartbeat, so that a
///   launcher that checks the discovery does not wait a full heartbeat for the first evidence. It is long enough to
///   make the counters useful: PTP (Precision Time Protocol) Sync runs at 1-8 messages a second, so 10 seconds gives hundreds of chances to hear one.
/// * `clock_timeout` (`clock_timeout_s`): the agent removes a clock that is silent for this time. PTP is continuous:
///   a healthy clock is never silent for 30 seconds at a standard rate. Thus silence means gone, not idle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub heartbeat: Duration,
    pub first_flush: Duration,
    pub clock_timeout: Duration,
}

impl Settings {
    /// Reads the settings from the text of `config.ini`.
    ///
    /// Why: each key is necessary, in whole seconds above zero. A missing or wrong key is NAMED in the error, and gets
    /// no default value: a guessed interval is an interval that nobody sees. `first_flush_s` must not be more than
    /// `heartbeat_s`.
    pub fn from_configuration_text(text: &str) -> Result<Settings, String> {
        let configuration = apk_plugin_runner::ini_to_json(text);
        let section = configuration
            .get(crate::self_test::MODULE)
            .ok_or_else(|| format!("config.ini has no [{}] section", crate::self_test::MODULE))?;
        let seconds = |key: &str| -> Result<Duration, String> {
            let raw = section
                .get(key)
                .and_then(|value| value.as_str())
                .ok_or_else(|| format!("config.ini declares no {key}"))?;
            let whole_seconds: u64 = raw
                .parse()
                .map_err(|_| format!("{key} = {raw} is not whole seconds"))?;
            if whole_seconds == 0 {
                return Err(format!("{key} = 0 is not an interval"));
            }
            Ok(Duration::from_secs(whole_seconds))
        };
        let settings = Settings {
            heartbeat: seconds("heartbeat_s")?,
            first_flush: seconds("first_flush_s")?,
            clock_timeout: seconds("clock_timeout_s")?,
        };
        if settings.first_flush > settings.heartbeat {
            return Err(
                "first_flush_s is above heartbeat_s: the first flush would come late".into(),
            );
        }
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RP-14: the cadence and the drop timeout come from the configuration, and the error names a bad value.
    #[test]
    fn intervals_come_from_the_configuration_file() {
        let settings = Settings::from_configuration_text(crate::self_test::CONFIGURATION_FILE_TEXT)
            .expect("config.ini is a complete [ptp]");
        assert_eq!(settings.heartbeat, Duration::from_secs(30));
        assert_eq!(settings.first_flush, Duration::from_secs(10));
        assert_eq!(settings.clock_timeout, Duration::from_secs(30));
        let complete = "[ptp]\nheartbeat_s = 30\nfirst_flush_s = 10\nclock_timeout_s = 30\n";
        assert!(Settings::from_configuration_text(complete).is_ok());
        assert!(
            Settings::from_configuration_text(&complete.replace("clock_timeout_s = 30\n", ""))
                .unwrap_err()
                .contains("clock_timeout_s")
        );
        assert!(
            Settings::from_configuration_text(
                &complete.replace("heartbeat_s = 30", "heartbeat_s = soon")
            )
            .unwrap_err()
            .contains("heartbeat_s")
        );
        assert!(
            Settings::from_configuration_text(
                &complete.replace("heartbeat_s = 30", "heartbeat_s = 0")
            )
            .is_err()
        );
        assert!(
            Settings::from_configuration_text(
                &complete.replace("first_flush_s = 10", "first_flush_s = 60")
            )
            .is_err()
        );
    }
}
