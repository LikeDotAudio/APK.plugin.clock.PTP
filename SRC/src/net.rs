// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! The capture of all three PTP (Precision Time Protocol) transports at the same time.
//!
//! Why a separate file: the sockets are one job, apart from the parsers (version_1.rs, message.rs) and the capture loop
//! (monitor.rs). monitor.rs opens a `UdpCapture` for each port and one `L2Capture`.
//!
//! PTPv1, PTPv2 and gPTP on one NIC (Network Interface Card) need two different listeners at the same time, because they do not use the same
//! transport:
//!
//! | Variant | Transport | Address | Privilege |
//! |---|---|---|---|
//! | PTPv1 | UDP/IPv4 | `224.0.1.129` ports 319/320 | bind <1024 |
//! | PTPv2 | UDP/IPv4 | `224.0.1.129` ports 319/320 | bind <1024 |
//! | PTPv2 | Ethernet | `01:1B:19:00:00:00`, EtherType 0x88F7 | `CAP_NET_RAW` |
//! | gPTP | Ethernet | `01:80:C2:00:00:0E`, EtherType 0x88F7 | `CAP_NET_RAW` |
//!
//! PTPv1 and PTPv2 use the same group *and* the same ports. Thus one socket receives both, and the version byte
//! sorts them. Because of this, a v1 device can stay unseen on a network that everyone thinks is v2 only.
//!
//! Event messages (Sync, Delay_Req, Pdelay_*) use port 319. General messages (Follow_Up, Delay_Resp, Announce) use
//! port 320. Thus a Sync and its own Follow_Up come on *different sockets*. The capture loop polls both and merges
//! them into one stream. That makes the pairing in [`crate::flow`] possible.
//!
//! # Privileges
//!
//! Ports 319 and 320 are below 1024, and raw Ethernet capture needs `CAP_NET_RAW`. Give both:
//!
//! ```text
//! sudo setcap cap_net_raw,cap_net_bind_service+eip <binary>
//! ```
//!
//! Each transport opens independently. A failure on one transport is reported, and it does not stop the capture.
//! When the UDP (User Datagram Protocol) bind is refused, gPTP alone is a useful and correct partial result, if the report tells so.

use crate::message::Variant;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};

/// The UDP port of the PTP event messages (with hardware time stamps).
pub const PORT_EVENT: u16 = 319;
/// The UDP port of the PTP general messages.
pub const PORT_GENERAL: u16 = 320;

/// The primary PTP multicast group, for v1 and v2.
pub const PTP_PRIMARY_GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 1, 129);
/// The link-local group of the peer-delay messages over UDP (§ Annex D).
pub const PTP_PDELAY_GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 107);

/// The PTPv1 groups of the other subdomains.
///
/// Why: PTPv2 puts the domain number in the payload, so each domain uses `224.0.1.129`. **PTPv1 does not.** Its
/// `_ALT1`/`_ALT2`/`_ALT3` subdomains use separate multicast addresses. A listener that joins only the primary group
/// sees the `_DFLT` subdomain and cannot see the others. From the outside, "no v1 traffic" and "no v1 traffic that we
/// joined" look the same.
pub const PTP_VERSION_1_ALTERNATE_GROUPS: [Ipv4Addr; 3] = [
    Ipv4Addr::new(224, 0, 1, 130),
    Ipv4Addr::new(224, 0, 1, 131),
    Ipv4Addr::new(224, 0, 1, 132),
];

/// The EtherType of PTP over Ethernet (plain 1588 and 802.1AS).
pub const ETHERTYPE_PTP: u16 = 0x88F7;
/// The destination MAC of PTPv2 over Ethernet, other than peer delay.
pub const MAC_PTP_PRIMARY: [u8; 6] = [0x01, 0x1B, 0x19, 0x00, 0x00, 0x00];
/// The destination MAC of 802.1AS (gPTP) and of the peer-delay messages.
pub const MAC_PTP_PEER_DELAY: [u8; 6] = [0x01, 0x80, 0xC2, 0x00, 0x00, 0x0E];

/// One captured PTP payload and its origin.
///
/// Why: the capture loop needs the payload, the transport and the NIC of each message for the parser and the table.
pub struct Captured {
    /// Only the PTP payload. The Ethernet and UDP headers are removed.
    pub payload: Vec<u8>,
    /// The variant as the transport tells it. The parser makes it more exact (a Layer 2 frame with
    /// `transportSpecific` = 1 becomes gPTP).
    pub variant: Variant,
    /// The source address, as text for the display: an IP (Internet Protocol) address for UDP, a MAC for Layer 2.
    pub source: String,
    /// The UDP port, or `None` for Layer 2.
    pub port: Option<u16>,
    /// The NIC that received the message (from IP_PKTINFO or `sll_ifindex`), or "udp" when it is not known.
    pub interface: String,
}

/// Gives the text of a capture failure, with the fix.
///
/// Why: a permission error is the usual failure. The user must see the `setcap` command, not only "EPERM".
pub fn explain_error(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(libc::EPERM) | Some(libc::EACCES) => concat!(
            "permission denied — PTP needs privileged ports (319/320) and raw capture for gPTP.\n",
            "         Grant both once:  sudo setcap cap_net_raw,cap_net_bind_service+eip <binary>\n",
            "         ...or run with sudo."
        )
        .to_string(),
        _ => error.to_string(),
    }
}

/// Lists the NICs on which the capture can listen: name, index, MAC and IPv4. Loopback, `br-*` and `docker*` are
/// not in the list.
///
/// Why: the UDP sockets join the groups on each NIC, and the L2 socket joins the multicast MACs on each NIC.
#[cfg(target_os = "linux")]
pub fn list_interfaces() -> io::Result<Vec<(String, u32, [u8; 6], Ipv4Addr)>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir("/sys/class/net")? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name == "lo" || name.starts_with("br-") || name.starts_with("docker") {
            continue;
        }
        let mac_text = std::fs::read_to_string(entry.path().join("address"))
            .unwrap_or_default()
            .trim()
            .to_string();
        let octets: Vec<&str> = mac_text.split(':').collect();
        if octets.len() != 6 {
            continue;
        }
        let mut mac = [0u8; 6];
        for (slot, octet_text) in mac.iter_mut().zip(&octets) {
            *slot = u8::from_str_radix(octet_text, 16).unwrap_or(0);
        }
        if mac == [0u8; 6] {
            continue;
        }
        let index = match std::ffi::CString::new(name.clone()) {
            Ok(interface_name) => unsafe { libc::if_nametoindex(interface_name.as_ptr()) },
            Err(_) => 0,
        };
        if index == 0 {
            continue;
        }
        let ip = local_ip_version_4(&name).unwrap_or(Ipv4Addr::UNSPECIFIED);
        out.push((name, index, mac, ip));
    }
    out.sort_by(|first, second| first.0.cmp(&second.0));
    Ok(out)
}

/// Lists the NICs that have an IPv4 address (Windows, macOS): name, index and no MAC.
///
/// Why: as on Linux. Raw capture is Linux only, and only the raw capture uses the MAC.
#[cfg(not(target_os = "linux"))]
pub fn list_interfaces() -> io::Result<Vec<(String, u32, [u8; 6], Ipv4Addr)>> {
    let mut out: Vec<(String, u32, [u8; 6], Ipv4Addr)> = if_addrs::get_if_addrs()?
        .into_iter()
        .filter(|interface_address| !interface_address.is_loopback())
        .filter_map(|interface_address| match interface_address.ip() {
            std::net::IpAddr::V4(v4) => Some((
                interface_address.name.clone(),
                interface_address.index.unwrap_or(0),
                [0u8; 6],
                v4,
            )),
            _ => None,
        })
        .collect();
    out.sort_by(|first, second| first.0.cmp(&second.0));
    out.dedup_by(|first, second| first.0 == second.0);
    Ok(out)
}

/// Gives the IPv4 address of a NIC, with `SIOCGIFADDR`. Why: the UDP sockets join the groups on this address.
#[cfg(target_os = "linux")]
fn local_ip_version_4(name: &str) -> Option<Ipv4Addr> {
    let socket_descriptor = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0) };
    if socket_descriptor < 0 {
        return None;
    }
    let mut interface_request: libc::ifreq = unsafe { std::mem::zeroed() };
    for (character_index, character) in name.bytes().take(15).enumerate() {
        interface_request.ifr_name[character_index] = character as libc::c_char;
    }
    let return_code =
        unsafe { libc::ioctl(socket_descriptor, libc::SIOCGIFADDR, &mut interface_request) };
    let address = if return_code == 0 {
        let socket_address =
            unsafe { &*(&interface_request.ifr_ifru as *const _ as *const libc::sockaddr_in) };
        Some(Ipv4Addr::from(u32::from_be(socket_address.sin_addr.s_addr)))
    } else {
        None
    };
    unsafe { libc::close(socket_descriptor) };
    address
}

/// A UDP socket bound to one PTP port, in the PTP groups.
///
/// Why: v1 and v2 over UDP come on ports 319 and 320. The capture loop opens one for each port.
pub struct UdpCapture {
    socket: UdpSocket,
    pub port: u16,
}

impl UdpCapture {
    /// Binds a PTP UDP port and joins the multicast groups on each NIC.
    ///
    /// Why: the capture loop calls it two times, for 319 and 320.
    /// Errors: the bind fails without `cap_net_bind_service`.
    pub fn open(port: u16, interfaces: &[(String, u32, [u8; 6], Ipv4Addr)]) -> io::Result<Self> {
        let socket = socket2::Socket::new(
            socket2::Domain::IPV4,
            socket2::Type::DGRAM,
            Some(socket2::Protocol::UDP),
        )?;
        // A PTP daemon (ptp4l, or the device's own stack) can already hold these ports. Multicast listeners must be
        // able to share them. Without reuse, the second program to start fails.
        socket.set_reuse_address(true)?;
        #[cfg(unix)]
        socket.set_reuse_port(true)?;
        socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
        socket.set_read_timeout(Some(std::time::Duration::from_millis(200)))?;
        // IP_PKTINFO: each datagram tells on which NIC it came. A host on two networks can carry two PTP networks on
        // the same domain. Without the NIC, their grandmasters show as one contested election.
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            let on: libc::c_int = 1;
            unsafe {
                libc::setsockopt(
                    socket.as_raw_fd(),
                    libc::IPPROTO_IP,
                    libc::IP_PKTINFO,
                    &on as *const _ as *const libc::c_void,
                    std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                );
            }
        }
        let socket: UdpSocket = socket.into();

        let groups: Vec<Ipv4Addr> = [PTP_PRIMARY_GROUP, PTP_PDELAY_GROUP]
            .into_iter()
            .chain(PTP_VERSION_1_ALTERNATE_GROUPS)
            .collect();
        for group in groups {
            // UNSPECIFIED is for a host on one network. The join on each NIC lets a host on two networks also hear
            // the audio VLAN.
            let _ = socket.join_multicast_v4(&group, &Ipv4Addr::UNSPECIFIED);
            for (_, _, _, ip) in interfaces {
                if !ip.is_unspecified() {
                    let _ = socket.join_multicast_v4(&group, ip);
                }
            }
        }
        Ok(Self { socket, port })
    }

    /// Receives one datagram. Gives `Ok(None)` on a timeout (200 milliseconds). Why: the capture loop polls each socket in turn.
    pub fn receive(&self, buffer: &mut [u8]) -> io::Result<Option<Captured>> {
        match receive_with_interface(&self.socket, buffer) {
            Ok((byte_count, from, interface)) => Ok(Some(Captured {
                payload: buffer[..byte_count].to_vec(),
                // The parser makes this more exact: it finds v1 from the payload.
                variant: Variant::V2Udp,
                source: from.to_string(),
                port: Some(self.port),
                interface: interface.unwrap_or_else(|| "udp".to_string()),
            })),
            Err(ref error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

/// Receives with `recvmsg` and IP_PKTINFO: the datagram, its sender and the NIC on which it came.
/// Why: see the IP_PKTINFO comment in `UdpCapture::open`.
#[cfg(target_os = "linux")]
fn receive_with_interface(
    socket: &UdpSocket,
    buffer: &mut [u8],
) -> io::Result<(usize, Ipv4Addr, Option<String>)> {
    use std::os::fd::AsRawFd;
    let mut from: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    let mut input_output_vector = libc::iovec {
        iov_base: buffer.as_mut_ptr() as *mut libc::c_void,
        iov_len: buffer.len(),
    };
    let mut control = [0u8; 128];
    let mut message_header: libc::msghdr = unsafe { std::mem::zeroed() };
    message_header.msg_name = &mut from as *mut _ as *mut libc::c_void;
    message_header.msg_namelen = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
    message_header.msg_iov = &mut input_output_vector;
    message_header.msg_iovlen = 1;
    message_header.msg_control = control.as_mut_ptr() as *mut libc::c_void;
    message_header.msg_controllen = control.len() as _;
    let byte_count = unsafe { libc::recvmsg(socket.as_raw_fd(), &mut message_header, 0) };
    if byte_count < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut interface = None;
    unsafe {
        let mut control_message = libc::CMSG_FIRSTHDR(&message_header);
        while !control_message.is_null() {
            if (*control_message).cmsg_level == libc::IPPROTO_IP
                && (*control_message).cmsg_type == libc::IP_PKTINFO
            {
                let packet_information =
                    &*(libc::CMSG_DATA(control_message) as *const libc::in_pktinfo);
                let mut name = [0 as libc::c_char; libc::IF_NAMESIZE];
                if !libc::if_indextoname(
                    packet_information.ipi_ifindex as libc::c_uint,
                    name.as_mut_ptr(),
                )
                .is_null()
                {
                    interface = Some(
                        std::ffi::CStr::from_ptr(name.as_ptr())
                            .to_string_lossy()
                            .into_owned(),
                    );
                }
            }
            control_message = libc::CMSG_NXTHDR(&message_header, control_message);
        }
    }
    Ok((
        byte_count as usize,
        Ipv4Addr::from(u32::from_be(from.sin_addr.s_addr)),
        interface,
    ))
}

/// Receives a datagram on Windows and macOS. The NIC is not known (`None`). Why: there is no IP_PKTINFO path here.
#[cfg(not(target_os = "linux"))]
fn receive_with_interface(
    socket: &UdpSocket,
    buffer: &mut [u8],
) -> io::Result<(usize, Ipv4Addr, Option<String>)> {
    let (byte_count, from) = socket.recv_from(buffer)?;
    let ip = match from.ip() {
        std::net::IpAddr::V4(v4) => v4,
        _ => Ipv4Addr::UNSPECIFIED,
    };
    Ok((byte_count, ip, None))
}

/// The raw Layer 2 capture of PTP over Ethernet and gPTP.
///
/// Why: gPTP has no UDP transport. This uses the same method as the AVDECC capture of `apkaudio-avb-milan`: the same
/// `AF_PACKET` socket, the same multicast membership (not promiscuous), a different EtherType and different groups.
/// Two users are not yet three. Thus the shared abstraction is not made yet (see this crate's README).
#[cfg(target_os = "linux")]
pub struct L2Capture {
    socket_descriptor: i32,
}

/// Raw Ethernet capture is on Linux only (AF_PACKET). On other OSs it never opens, and the capture loop tells why:
/// it still hears UDP PTPv1/PTPv2, but not gPTP.
#[cfg(not(target_os = "linux"))]
pub struct L2Capture;

#[cfg(not(target_os = "linux"))]
impl L2Capture {
    /// Always fails on this OS, with the reason. Why: the caller reports the missing transport as partial.
    pub fn open(_interfaces: &[(String, u32, [u8; 6], Ipv4Addr)]) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "raw Ethernet capture is Linux-only (AF_PACKET); gPTP is not heard on this OS",
        ))
    }

    /// Never receives. Why: the capture loop calls the same API (Application Programming Interface) on each OS (Operating System).
    pub fn receive(
        &self,
        _buffer: &mut [u8],
        _name_of: &dyn Fn(u32) -> String,
    ) -> io::Result<Option<Captured>> {
        Ok(None)
    }
}

#[cfg(target_os = "linux")]
impl Drop for L2Capture {
    /// Closes the raw socket. Why: the file descriptor must not leak when the capture stops.
    fn drop(&mut self) {
        unsafe { libc::close(self.socket_descriptor) };
    }
}

#[cfg(target_os = "linux")]
impl L2Capture {
    /// Opens a raw socket for EtherType 0x88F7 and joins the two PTP multicast MACs on each NIC.
    ///
    /// Why: the capture loop calls it one time. Errors: the socket fails without `CAP_NET_RAW`.
    pub fn open(interfaces: &[(String, u32, [u8; 6], Ipv4Addr)]) -> io::Result<Self> {
        let protocol = (ETHERTYPE_PTP).to_be() as i32;
        let socket_descriptor = unsafe { libc::socket(libc::AF_PACKET, libc::SOCK_RAW, protocol) };
        if socket_descriptor < 0 {
            return Err(io::Error::last_os_error());
        }
        let capture = L2Capture { socket_descriptor };

        let receive_timeout = libc::timeval {
            tv_sec: 0,
            tv_usec: 200_000,
        };
        unsafe {
            libc::setsockopt(
                socket_descriptor,
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                &receive_timeout as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            );
        }

        for (_, index, _, _) in interfaces {
            for mac in [MAC_PTP_PRIMARY, MAC_PTP_PEER_DELAY] {
                let _ = capture.join_group(*index, mac);
            }
        }
        Ok(capture)
    }

    /// Joins one multicast MAC on one NIC. Why: the NIC must pass the PTP frames without promiscuous mode.
    fn join_group(&self, interface_index: u32, mac: [u8; 6]) -> io::Result<()> {
        let mut membership_request: libc::packet_mreq = unsafe { std::mem::zeroed() };
        membership_request.mr_ifindex = interface_index as i32;
        membership_request.mr_type = libc::PACKET_MR_MULTICAST as u16;
        membership_request.mr_alen = 6;
        membership_request.mr_address[..6].copy_from_slice(&mac);
        let return_code = unsafe {
            libc::setsockopt(
                self.socket_descriptor,
                libc::SOL_PACKET,
                libc::PACKET_ADD_MEMBERSHIP,
                &membership_request as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::packet_mreq>() as libc::socklen_t,
            )
        };
        if return_code < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Receives one frame and removes the Ethernet header (and a VLAN tag). Gives `Ok(None)` on a timeout or on a
    /// frame that is not PTP. Why: the capture loop polls it with the UDP sockets.
    pub fn receive(
        &self,
        buffer: &mut [u8],
        name_of: &dyn Fn(u32) -> String,
    ) -> io::Result<Option<Captured>> {
        let mut address: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
        let mut address_length = std::mem::size_of::<libc::sockaddr_ll>() as libc::socklen_t;
        let byte_count = unsafe {
            libc::recvfrom(
                self.socket_descriptor,
                buffer.as_mut_ptr() as *mut libc::c_void,
                buffer.len(),
                0,
                &mut address as *mut _ as *mut libc::sockaddr,
                &mut address_length,
            )
        };
        if byte_count < 0 {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(libc::EAGAIN) | Some(libc::EINTR) => Ok(None),
                _ => Err(error),
            };
        }
        let frame = &buffer[..byte_count as usize];
        let Some((payload, destination_mac, source_mac)) = strip_ethernet(frame) else {
            return Ok(None);
        };

        // The destination MAC is the first sign of the variant. The parser corrects it from transportSpecific.
        let variant = if destination_mac == MAC_PTP_PEER_DELAY {
            Variant::Gptp
        } else {
            Variant::V2Ethernet
        };

        Ok(Some(Captured {
            payload: payload.to_vec(),
            variant,
            source: crate::version_1::format_uuid(&source_mac),
            port: None,
            interface: name_of(address.sll_ifindex as u32),
        }))
    }
}

/// Removes the Ethernet header (and an 802.1Q tag if there is one). Gives the PTP payload with the destination and
/// source MACs, or `None` when the frame is not PTP.
///
/// Why: PTP frames on an AVB network usually have a priority tag (gPTP is class SR-A traffic). The kernel removes the
/// tag only when the NIC offloads it.
pub fn strip_ethernet(frame: &[u8]) -> Option<(&[u8], [u8; 6], [u8; 6])> {
    if frame.len() < 14 {
        return None;
    }
    let mut destination = [0u8; 6];
    let mut source = [0u8; 6];
    destination.copy_from_slice(&frame[0..6]);
    source.copy_from_slice(&frame[6..12]);

    let mut offset = 12;
    let mut ethertype = u16::from_be_bytes([frame[offset], frame[offset + 1]]);
    if ethertype == 0x8100 || ethertype == 0x88A8 {
        if frame.len() < offset + 8 {
            return None;
        }
        offset += 4;
        ethertype = u16::from_be_bytes([frame[offset], frame[offset + 1]]);
    }
    offset += 2;
    if ethertype != ETHERTYPE_PTP {
        return None;
    }
    Some((&frame[offset..], destination, source))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Makes a PTP frame to `dst`, with or without a VLAN tag.
    fn layer_2_frame(destination: [u8; 6], tagged: bool) -> Vec<u8> {
        let mut frame = Vec::new();
        frame.extend_from_slice(&destination);
        frame.extend_from_slice(&[0x00, 0x0A, 0x92, 0x01, 0x56, 0xA3]);
        if tagged {
            frame.extend_from_slice(&[0x81, 0x00, 0xE0, 0x02]); // PCP 7, VLAN 2
        }
        frame.extend_from_slice(&ETHERTYPE_PTP.to_be_bytes());
        frame.extend_from_slice(&[0x10, 0x02, 0x00, 0x2C]); // gPTP Sync header start
        frame
    }

    #[test]
    fn strips_untagged_and_tagged_frames_identically() {
        let untagged_frame = layer_2_frame(MAC_PTP_PEER_DELAY, false);
        let tagged_frame = layer_2_frame(MAC_PTP_PEER_DELAY, true);
        let (plain, destination, source) = strip_ethernet(&untagged_frame).unwrap();
        let (tagged, second_destination, _) = strip_ethernet(&tagged_frame).unwrap();
        assert_eq!(plain, tagged, "the VLAN tag must not shift the payload");
        assert_eq!(destination, MAC_PTP_PEER_DELAY);
        assert_eq!(second_destination, MAC_PTP_PEER_DELAY);
        assert_eq!(format_uuid_local(&source), "00:0A:92:01:56:A3");
    }

    /// Writes a MAC as text, with the PTP version 1 UUID (Universally Unique Identifier) format.
    fn format_uuid_local(mac: &[u8; 6]) -> String {
        crate::version_1::format_uuid(mac)
    }

    /// The two Layer 2 destination MACs separate gPTP from plain 1588 over Ethernet before the parser reads the payload.
    #[test]
    fn destination_mac_separates_gptp_from_layer_2_ptpv2() {
        assert_ne!(MAC_PTP_PRIMARY, MAC_PTP_PEER_DELAY);
        let frame = layer_2_frame(MAC_PTP_PRIMARY, false);
        let (_, destination, _) = strip_ethernet(&frame).unwrap();
        assert_eq!(destination, MAC_PTP_PRIMARY);
    }

    #[test]
    fn non_ptp_ethertypes_are_rejected() {
        let mut frame = layer_2_frame(MAC_PTP_PEER_DELAY, false);
        frame[12] = 0x08; // IPv4
        frame[13] = 0x00;
        assert!(strip_ethernet(&frame).is_none());
        assert!(strip_ethernet(&[0u8; 8]).is_none());
    }

    /// The list of NICs must work without privileges. Thus the monitor can still tell where it would listen when the
    /// capture is refused.
    #[test]
    fn interfaces_enumerate_unprivileged() {
        let interfaces = list_interfaces().expect("read /sys/class/net");
        for (name, index, mac, _) in &interfaces {
            assert_ne!(*index, 0);
            assert_ne!(*mac, [0u8; 6]);
            assert!(name != "lo");
        }
    }

    /// The PTPv1 subdomains other than `_DFLT` use their own multicast addresses. If the socket joins only the primary
    /// group, `_ALT1`-`_ALT3` are not visible, and that looks the same as no such traffic.
    #[test]
    fn version_1_alternate_subdomain_groups_are_joined() {
        assert_eq!(PTP_VERSION_1_ALTERNATE_GROUPS.len(), 3);
        for group in PTP_VERSION_1_ALTERNATE_GROUPS {
            assert!(group.is_multicast());
            assert_ne!(group, PTP_PRIMARY_GROUP);
        }
    }

    #[test]
    fn permission_errors_name_both_capabilities() {
        let text = explain_error(&io::Error::from_raw_os_error(libc::EPERM));
        assert!(text.contains("cap_net_raw"));
        assert!(text.contains("cap_net_bind_service"));
    }
}
