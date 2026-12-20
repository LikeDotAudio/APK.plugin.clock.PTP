// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! PTPv1 (Precision Time Protocol version 1, IEEE (Institute of Electrical and Electronics Engineers) 1588-2002) parsing.
//!
//! Why a separate file: PTPv1 needs its own parser. message.rs reads only PTPv2 and gPTP.
//! net.rs and monitor.rs call `is_version_1` and `parse` for each datagram; bin/ptp-monitor.rs shows the result.
//!
//! # Why PTPv1 needs its own parser
//!
//! PTPv1 is not PTPv2 with an older version number. The header has a different shape. Only the transport is the
//! same. PTPv1 uses the same multicast group and the same UDP (User Datagram Protocol) ports as PTPv2. Thus a v1 device can hide on a network
//! that people think is all v2.
//!
//! ```text
//! PTPv1 header (40 bytes)
//!   0..1    versionPTP = 1          <- the discriminator
//!   2..3    versionNetwork = 1
//!   4..19   subdomain (16-byte NUL/space padded name, for example "_DFLT")
//!   20      messageType  (1 = event, 2 = general)
//!   21      sourceCommunicationTechnology
//!   22..27  sourceUuid (6 bytes — a MAC, not a 64-bit clock identity)
//!   28..29  sourcePortId
//!   30..31  sequenceId
//!   32      control (0=Sync 1=Delay_Req 2=Follow_Up 3=Delay_Resp 4=Management)
//!   33      reserved
//!   34..35  flags
//!   36..39  reserved
//! ```
//!
//! Two differences are important in a mixed capture:
//!
//! * **The identity is a 6-byte UUID (Universally Unique Identifier), not an 8-byte clock identity.** There is no `FF:FE` in the middle; the UUID is
//!   the MAC. Thus a v1 clock and a v2 clock on the same device have identities that look unrelated, unless you add
//!   the `FF:FE` yourself.
//! * **`control` (byte 32) names the message, not `messageType` (byte 20).** Byte 20 only tells event or general.
//!   If you read byte 20 as the v2 messageType, each v1 Sync shows as a Delay_Req.

/// The PTPv1 message kinds, from the `control` field at byte 32.
///
/// Why: `control` names the message in v1. The monitor shows the kind and pairs Sync with Follow_Up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V1MessageType {
    Sync,
    DelayReq,
    FollowUp,
    DelayResp,
    Management,
    Other(u8),
}

impl V1MessageType {
    /// Reads the kind from the `control` byte. Why: `parse` uses it for byte 32.
    fn from_control(control: u8) -> Self {
        match control {
            0 => Self::Sync,
            1 => Self::DelayReq,
            2 => Self::FollowUp,
            3 => Self::DelayResp,
            4 => Self::Management,
            other_value => Self::Other(other_value),
        }
    }

    /// Gives the kind's name as the standard writes it ("Sync", "Delay_Req" …). Why: the monitor's lines show it.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Sync => "Sync",
            Self::DelayReq => "Delay_Req",
            Self::FollowUp => "Follow_Up",
            Self::DelayResp => "Delay_Resp",
            Self::Management => "Management",
            Self::Other(_) => "Unknown",
        }
    }
}

/// One parsed PTPv1 message.
///
/// Why: net.rs gives this to the monitor, which adds the v1 clock to the clock table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct V1Message {
    pub message_type: V1MessageType,
    /// `_DFLT`, `_ALT1` …: the v1 name for a domain.
    pub subdomain: String,
    /// The 6-byte source UUID. This is a MAC address.
    pub source_uuid: [u8; 6],
    pub source_port_id: u16,
    pub sequence_id: u16,
    /// True for event messages (Sync, Delay_Req). The receiver records a time stamp for each event message.
    pub is_event: bool,
    pub flags: u16,
}

/// The reason why `parse` refuses a payload. Why: the capture skips a payload that is not v1, and a test checks why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V1ParseError {
    TooShort(usize),
    /// `versionPTP` is not 1.
    NotVersion1(u16),
}

/// Tells if this payload is PTPv1 (`versionPTP` = 1).
///
/// Why: v1 and v2 use the same ports. net.rs checks this before it reads the payload as v2.
pub fn is_version_1(payload: &[u8]) -> bool {
    payload.len() >= 2 && u16::from_be_bytes([payload[0], payload[1]]) == 1
}

/// Writes a v1 source UUID as `00:0A:92:01:56:A3`. Why: the monitor and the clock table show it.
pub fn format_uuid(uuid: &[u8; 6]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        uuid[0], uuid[1], uuid[2], uuid[3], uuid[4], uuid[5]
    )
}

/// Makes the EUI-64 form of a v1 UUID: the MAC with `FF:FE` in the middle, as in a v2 clock identity.
///
/// Why: a device that runs both stacks gives a 6-byte UUID to v1 and an 8-byte clock identity to v2. The two look
/// unrelated. A v2 identity is usually the MAC with `FF:FE` in the middle. Thus the same change to the v1 UUID lets
/// the monitor show one device as one clock in v1 and in v2.
///
/// This is a convention, not a rule. A caller must use a match as strong evidence, not as proof.
pub fn uuid_as_clock_identity(uuid: &[u8; 6]) -> [u8; 8] {
    [
        uuid[0], uuid[1], uuid[2], 0xFF, 0xFE, uuid[3], uuid[4], uuid[5],
    ]
}

/// Gives the number of the v2 domain that agrees with a v1 subdomain (`_ALT1` = 1 … `_ALT3` = 3, else 0).
///
/// Why: v1 has no domain number; it gives its subdomains names (`_DFLT`, `_ALT1` …). This map lets a v1 row and a v2
/// row use one `domain` column and one `--domain` filter. `subdomain` stays the true identifier.
pub fn subdomain_as_domain(name: &str) -> u8 {
    match name {
        "_ALT1" => 1,
        "_ALT2" => 2,
        "_ALT3" => 3,
        _ => 0,
    }
}

/// Reads a PTPv1 message from a UDP payload.
///
/// Why: net.rs calls this for each payload that `is_version_1` accepts.
/// Errors: a payload shorter than 40 bytes, or a `versionPTP` that is not 1.
pub fn parse(payload: &[u8]) -> Result<V1Message, V1ParseError> {
    if payload.len() < 40 {
        return Err(V1ParseError::TooShort(payload.len()));
    }
    let version = u16::from_be_bytes([payload[0], payload[1]]);
    if version != 1 {
        return Err(V1ParseError::NotVersion1(version));
    }

    // The subdomain is a 16-byte field with NULs at the end. The NULs are not part of the name.
    let subdomain = payload[4..20]
        .iter()
        .take_while(|&&byte| byte != 0)
        .map(|&byte| byte as char)
        .collect::<String>()
        .trim()
        .to_string();

    let mut source_uuid = [0u8; 6];
    source_uuid.copy_from_slice(&payload[22..28]);

    Ok(V1Message {
        // Byte 32 (control) names the message, NOT byte 20.
        message_type: V1MessageType::from_control(payload[32]),
        subdomain,
        source_uuid,
        source_port_id: u16::from_be_bytes([payload[28], payload[29]]),
        sequence_id: u16::from_be_bytes([payload[30], payload[31]]),
        is_event: payload[20] == 1,
        flags: u16::from_be_bytes([payload[34], payload[35]]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Makes a 44-byte v1 frame with the given control, message type, sequence and subdomain.
    fn version_1_frame(control: u8, message_type: u8, sequence: u16, subdomain: &str) -> Vec<u8> {
        let mut frame = vec![0u8; 44];
        frame[0..2].copy_from_slice(&1u16.to_be_bytes()); // versionPTP = 1
        frame[2..4].copy_from_slice(&1u16.to_be_bytes()); // versionNetwork = 1
        frame[4..4 + subdomain.len()].copy_from_slice(subdomain.as_bytes());
        frame[20] = message_type;
        frame[22..28].copy_from_slice(&[0x00, 0x0A, 0x92, 0x01, 0x56, 0xA3]);
        frame[28..30].copy_from_slice(&1u16.to_be_bytes());
        frame[30..32].copy_from_slice(&sequence.to_be_bytes());
        frame[32] = control;
        frame
    }

    #[test]
    fn parses_a_version_1_sync() {
        let message = parse(&version_1_frame(0, 1, 900, "_DFLT")).unwrap();
        assert_eq!(message.message_type, V1MessageType::Sync);
        assert_eq!(message.subdomain, "_DFLT");
        assert_eq!(format_uuid(&message.source_uuid), "00:0A:92:01:56:A3");
        assert_eq!(message.sequence_id, 900);
        assert!(message.is_event);
    }

    /// The trap: byte 20 tells event or general, and byte 32 names the message. If the parser read byte 20 as the v2
    /// messageType, this Sync (message type 1) would show as a Delay_Req.
    #[test]
    fn control_field_names_the_message_not_byte_20() {
        let sync = parse(&version_1_frame(0, 1, 1, "_DFLT")).unwrap();
        assert_eq!(sync.message_type, V1MessageType::Sync);

        // Follow_Up is a general message (byte 20 = 2) with control = 2.
        let follow_up = parse(&version_1_frame(2, 2, 1, "_DFLT")).unwrap();
        assert_eq!(follow_up.message_type, V1MessageType::FollowUp);
        assert!(!follow_up.is_event);
    }

    #[test]
    fn subdomain_padding_is_not_part_of_the_name() {
        let message = parse(&version_1_frame(0, 1, 1, "_ALT1")).unwrap();
        assert_eq!(message.subdomain, "_ALT1");
        assert_eq!(message.subdomain.len(), 5, "NUL padding must be trimmed");
    }

    /// v1 and v2 use the same wire. Thus the version check must be exact.
    #[test]
    fn version_discrimination_is_exact() {
        assert!(is_version_1(&version_1_frame(0, 1, 1, "_DFLT")));

        // A PTPv2 header: byte 0 is messageType|transportSpecific, byte 1 is the version. As a big-endian u16, this
        // is far from 1.
        let mut version_2_header = vec![0u8; 40];
        version_2_header[0] = 0x1B; // gPTP Announce
        version_2_header[1] = 0x02;
        assert!(!is_version_1(&version_2_header));
        assert_eq!(
            parse(&version_2_header),
            Err(V1ParseError::NotVersion1(0x1B02))
        );
    }

    /// The monitor must show one device on both stacks as one clock.
    #[test]
    fn version_1_uuid_maps_onto_the_version_2_clock_identity_convention() {
        let uuid = [0x00, 0x0A, 0x92, 0x01, 0x56, 0xA3];
        let identity = uuid_as_clock_identity(&uuid);
        // The grandmaster on the test bench, as PTPv2 names it.
        assert_eq!(
            crate::message::format_clock_id(&identity),
            "00:0A:92:FF:FE:01:56:A3"
        );
        // The conversion back gives the same UUID.
        assert_eq!(crate::message::clock_id_to_mac(&identity), Some(uuid));
    }

    #[test]
    fn short_payloads_are_refused() {
        assert_eq!(parse(&[0, 1, 0, 1]), Err(V1ParseError::TooShort(4)));
    }
}
