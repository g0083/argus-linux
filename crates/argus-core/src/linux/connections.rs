//! Linux TCP/UDP connection and port listing from `/proc/net/{tcp,tcp6,udp,udp6}`
//! matched to owning PIDs via `/proc/<pid>/fd/*` socket inodes.

use std::collections::HashMap;
use std::fs;
use std::net::{Ipv4Addr, Ipv6Addr};

use crate::connections::Connection;

fn build_inode_pid_map() -> HashMap<u64, u32> {
    let mut map = HashMap::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return map;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let Ok(fds) = fs::read_dir(entry.path().join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            let Ok(target) = fs::read_link(fd.path()) else {
                continue;
            };
            let Some(s) = target.to_str() else { continue };
            if let Some(rest) = s.strip_prefix("socket:[").and_then(|r| r.strip_suffix(']')) {
                if let Ok(inode) = rest.parse::<u64>() {
                    map.entry(inode).or_insert(pid);
                }
            }
        }
    }
    map
}

fn parse_ipv4_hex(hex: &str) -> Option<String> {
    if hex.len() != 8 {
        return None;
    }
    let raw = u32::from_str_radix(hex, 16).ok()?;
    // `/proc/net/tcp` stores IPv4 in host byte order (little-endian on x86_64/arm64).
    let bytes = raw.to_ne_bytes();
    Some(Ipv4Addr::from(bytes).to_string())
}

fn parse_ipv6_hex(hex: &str) -> Option<String> {
    if hex.len() != 32 {
        return None;
    }
    let mut bytes = [0u8; 16];
    for i in 0..4 {
        let word = u32::from_str_radix(&hex[i * 8..(i + 1) * 8], 16).ok()?;
        let wbytes = word.to_ne_bytes();
        bytes[i * 4..i * 4 + 4].copy_from_slice(&wbytes);
    }
    Some(Ipv6Addr::from(bytes).to_string())
}

fn parse_endpoint(token: &str, ipv6: bool) -> Option<(String, u16)> {
    let (addr_hex, port_hex) = token.split_once(':')?;
    let port = u16::from_str_radix(port_hex, 16).ok()?;
    let addr = if ipv6 {
        parse_ipv6_hex(addr_hex)?
    } else {
        parse_ipv4_hex(addr_hex)?
    };
    Some((addr, port))
}

fn tcp_state(hex: &str) -> Option<&'static str> {
    match u8::from_str_radix(hex, 16).ok()? {
        0x01 => Some("established"),
        0x02 => Some("synSent"),
        0x03 => Some("synReceived"),
        0x04 => Some("finWait1"),
        0x05 => Some("finWait2"),
        0x06 => Some("timeWait"),
        0x07 => Some("closed"),
        0x08 => Some("closeWait"),
        0x09 => Some("lastAck"),
        0x0A => Some("listen"),
        0x0B => Some("closing"),
        _ => None,
    }
}

fn parse_proc_net_table(
    path: &str,
    protocol: &'static str,
    ipv6: bool,
    inodes: &HashMap<u64, u32>,
    out: &mut Vec<Connection>,
) {
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 10 {
            continue;
        }
        let Some((local_address, local_port)) = parse_endpoint(cols[1], ipv6) else {
            continue;
        };
        let Some((remote_addr, remote_port)) = parse_endpoint(cols[2], ipv6) else {
            continue;
        };
        let state = if protocol == "tcp" {
            tcp_state(cols[3])
        } else {
            None
        };
        let inode = cols[9].parse::<u64>().unwrap_or(0);
        let pid = inodes.get(&inode).copied().unwrap_or(0);

        let is_listen_or_udp = protocol == "udp" || state == Some("listen");
        let (remote_address, remote_port) = if is_listen_or_udp && remote_port == 0 {
            (None, None)
        } else {
            (Some(remote_addr), Some(remote_port))
        };

        out.push(Connection {
            protocol,
            ipv6,
            local_address,
            local_port,
            remote_address,
            remote_port,
            state,
            pid,
        });
    }
}

pub fn list() -> Vec<Connection> {
    let inodes = build_inode_pid_map();
    let mut out = Vec::new();
    parse_proc_net_table("/proc/net/tcp", "tcp", false, &inodes, &mut out);
    parse_proc_net_table("/proc/net/tcp6", "tcp", true, &inodes, &mut out);
    parse_proc_net_table("/proc/net/udp", "udp", false, &inodes, &mut out);
    parse_proc_net_table("/proc/net/udp6", "udp", true, &inodes, &mut out);
    out
}
