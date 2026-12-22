//! Any device on the network can send the discovery daemon a packet, before
//! pairing. The release app aborts on a panic, so a malformed one must never
//! reach one: mdns-sd 0.11.5 indexed past the end of short records, and that
//! closed the Mac app (2026-12-22).
#![cfg(feature = "mdns")]
#![allow(clippy::expect_used)]

use std::net::{Ipv4Addr, UdpSocket};
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};

const A: u16 = 1;
const PTR: u16 = 12;
const HINFO: u16 = 13;
const TXT: u16 = 16;
const AAAA: u16 = 28;
const SRV: u16 = 33;
const NSEC: u16 = 47;

fn name(dotted: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for label in dotted.split('.').filter(|label| !label.is_empty()) {
        out.push(u8::try_from(label.len()).expect("short label"));
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    out
}

/// One mDNS response holding `records` as (name, type, data).
fn response(records: &[(&str, u16, Vec<u8>)]) -> Vec<u8> {
    let count = u16::try_from(records.len()).expect("few records");
    let mut out = vec![0, 0, 0x84, 0, 0, 0];
    out.extend_from_slice(&count.to_be_bytes());
    out.extend_from_slice(&[0; 4]);
    for (owner, kind, data) in records {
        out.extend_from_slice(&name(owner));
        out.extend_from_slice(&kind.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&120u32.to_be_bytes());
        out.extend_from_slice(&u16::try_from(data.len()).expect("short").to_be_bytes());
        out.extend_from_slice(data);
    }
    out
}

#[test]
fn malformed_packets_do_not_stop_discovery() {
    // A private port, and only loopback: nothing here reaches the network or
    // another program's discovery.
    let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("sender");
    let port = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .and_then(|socket| socket.local_addr())
        .expect("free port")
        .port();
    let daemon = ServiceDaemon::new_with_port(port).expect("daemon");
    let events = daemon.browse("_oyna._tcp.local.").expect("browse");
    let send = |packet: &[u8]| {
        sender
            .send_to(packet, (Ipv4Addr::LOCALHOST, port))
            .expect("send");
    };

    let mut srv = vec![0, 0, 0, 0];
    srv.extend_from_slice(&5901u16.to_be_bytes());
    srv.extend_from_slice(&name("host.local."));
    // Resends a good host's answer until the daemon reports it.
    let finds = |instance: &str| {
        let answer = response(&[
            ("_oyna._tcp.local.", PTR, name(instance)),
            (instance, SRV, srv.clone()),
            (instance, TXT, b"\x05ver=1".to_vec()),
            ("host.local.", A, vec![127, 0, 0, 1]),
        ]);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            send(&answer);
            if let Ok(ServiceEvent::ServiceResolved(host)) =
                events.recv_timeout(Duration::from_millis(100))
                && host.get_fullname() == instance
            {
                return true;
            }
        }
        false
    };
    // Without this the bad packets could arrive before the daemon listens.
    assert!(finds("before._oyna._tcp.local."), "daemon never listened");

    // Each record type cut short at every length, as the end of the packet.
    for (kind, data) in [
        (A, vec![127, 0, 0, 1]),
        (PTR, name("x._oyna._tcp.local.")),
        (HINFO, b"\x03arm\x05macos".to_vec()),
        (HINFO, vec![1, 0xff, 1, 0xff]),
        (TXT, b"\x05ver=1".to_vec()),
        (AAAA, vec![0; 16]),
        (SRV, srv.clone()),
        (NSEC, vec![0, 0, 4, 0x40, 0, 0, 8]),
    ] {
        for length in 0..=data.len() {
            send(&response(&[("x.local.", kind, data[..length].to_vec())]));
        }
    }

    assert!(
        finds("after._oyna._tcp.local."),
        "discovery stopped after malformed packets"
    );
}
