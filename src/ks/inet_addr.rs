//! KS INetAddr is an indexed set of IPv4 addresses. A subscript returns
//! another INetAddr, even for a single address. It is not an Array of strings.
use super::{Fault, Value};
use std::{net::Ipv4Addr, sync::Arc};

#[derive(Debug)]
pub(super) struct Addresses {
    ips: Vec<Ipv4Addr>,
    host: String,
}

impl Addresses {
    pub(super) fn value(ips: Vec<Ipv4Addr>, host: String) -> Value {
        Value::InetAddr(Arc::new(Self { ips, host }))
    }

    pub(super) fn first(&self) -> String {
        self.ips
            .first()
            .map(ToString::to_string)
            .unwrap_or_default()
    }

    pub(super) fn len(&self) -> usize {
        self.ips.len()
    }

    pub(super) fn member(&self, key: &str) -> Value {
        if key == "Host" {
            return Value::String(self.host.clone().into());
        }
        key.parse::<usize>()
            .ok()
            .and_then(|n| self.ips.get(n))
            .map(|ip| Self::value(vec![*ip], self.host.clone()))
            .unwrap_or(Value::Null)
    }
}

pub(super) fn construct(args: &[Value]) -> Result<Value, Fault> {
    if args.len() > 1 {
        return Err(Fault::api(7002, "Type mismatch"));
    }
    let name = hostname();
    let spec = args.first().map(Value::text).unwrap_or_default();
    let mut ips = Vec::new();
    if args.is_empty() {
        // Only a constructor with no argument enumerates all interfaces.
        local_ipv4(&mut ips);
        ips.retain(|ip| !ip.is_unspecified() && *ip != Ipv4Addr::LOCALHOST);
        if ips.is_empty() {
            ips.push(Ipv4Addr::LOCALHOST);
        }
    } else if spec.is_empty() || spec.eq_ignore_ascii_case(&name) {
        // Even null counts as an explicit argument. The local host name
        // selects one IPv4 address in OS resolver order, which can differ
        // from the order of the interface table. Never pass a KS-supplied
        // remote name to the resolver.
        use std::net::ToSocketAddrs;
        let addr = (name.as_str(), 0)
            .to_socket_addrs()
            .ok()
            .and_then(|mut addrs| {
                addrs.find_map(|a| match a.ip() {
                    std::net::IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip),
                    _ => None,
                })
            });
        ips.push(addr.unwrap_or(Ipv4Addr::LOCALHOST));
    } else if spec.eq_ignore_ascii_case("localhost") {
        ips.push(Ipv4Addr::LOCALHOST);
    } else if let Ok(ip) = spec.parse::<Ipv4Addr>() {
        ips.push(ip);
    } else {
        // An address lookup in a form is not permission to contact an
        // arbitrary external resolver. Support names from the local hosts file.
        let hosts = hosts_path();
        if let Ok(text) = std::fs::read_to_string(hosts) {
            for line in text.lines() {
                let mut fields = line
                    .split('#')
                    .next()
                    .unwrap_or_default()
                    .split_whitespace();
                let Some(ip) = fields.next().and_then(|s| s.parse().ok()) else {
                    continue;
                };
                if fields.any(|s| s.eq_ignore_ascii_case(&spec)) && !ips.contains(&ip) {
                    ips.push(ip);
                }
            }
        }
        return Ok(Addresses::value(ips, spec));
    }
    Ok(Addresses::value(ips, name))
}

#[cfg(windows)]
fn hosts_path() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
        .join(r"System32\drivers\etc\hosts")
}

#[cfg(not(windows))]
fn hosts_path() -> std::path::PathBuf {
    "/etc/hosts".into()
}

#[cfg(windows)]
pub(super) fn hostname() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "localhost".into())
}

#[cfg(windows)]
fn local_ipv4(ips: &mut Vec<Ipv4Addr>) {
    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn GetIpAddrTable(table: *mut u32, size: *mut u32, order: i32) -> u32;
    }
    // MIB_IPADDRTABLE starts with a DWORD count, then MIB_IPADDRROW
    // entries of five DWORDs and two USHORTs. The address is in network
    // byte order. Use an aligned, owned buffer and recheck the size on change.
    let mut size = 0;
    let mut table = Vec::<u32>::new();
    for _ in 0..3 {
        let data = if table.is_empty() {
            std::ptr::null_mut()
        } else {
            table.as_mut_ptr()
        };
        // SAFETY: size initially zero for the size probe. On each retry the
        // allocation holds at least size bytes, and GetIpAddrTable is synchronous.
        match unsafe { GetIpAddrTable(data, &mut size, 0) } {
            0 => {
                if let Some((&count, rows)) = table.split_first() {
                    for row in rows.as_chunks::<6>().0.iter().take(count as usize) {
                        ips.push(Ipv4Addr::from(row[0].to_ne_bytes()));
                    }
                }
                break;
            }
            122 if (4..=16_777_216).contains(&size) => table.resize((size as usize).div_ceil(4), 0),
            _ => break,
        }
    }
}

#[cfg(unix)]
pub(super) fn hostname() -> String {
    let mut bytes = [0u8; 256];
    // SAFETY: gethostname borrows the entire writable array for this call only.
    if unsafe { libc::gethostname(bytes.as_mut_ptr().cast(), bytes.len()) } != 0 {
        return "localhost".into();
    }
    let n = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..n]).into_owned()
}

#[cfg(unix)]
fn local_ipv4(ips: &mut Vec<Ipv4Addr>) {
    let mut head = std::ptr::null_mut();
    // SAFETY: this list is owned by getifaddrs until the single free below.
    // A non-null AF_INET entry points at a sockaddr_in on both Linux and BSD.
    unsafe {
        if libc::getifaddrs(&mut head) != 0 || head.is_null() {
            return;
        }
        let mut cursor = head;
        while let Some(entry) = cursor.as_ref() {
            if let Some(addr) = entry.ifa_addr.as_ref() {
                if i32::from(addr.sa_family) == libc::AF_INET {
                    let v4 = &*entry.ifa_addr.cast::<libc::sockaddr_in>();
                    ips.push(Ipv4Addr::from(v4.sin_addr.s_addr.to_ne_bytes()));
                }
            }
            cursor = entry.ifa_next;
        }
        libc::freeifaddrs(head);
    }
}
