//! The network check of the settings screen.

use super::*;

/// Reachability (STUN) + whether our public port matches the local one (a hint that P2P
/// will be easy), IPv6 and UPnP. Read-only: nothing is mapped on the router here.
#[tauri::command]
pub async fn check_network() -> Result<Value, String> {
    let (probe, link, ipv6, upnp) = tauri::async_runtime::spawn_blocking(move || {
        let (ipv6, upnp) = std::thread::scope(|s| {
            let v6 = s.spawn(gachi_net::has_ipv6);
            let up = s.spawn(gachi_net::upnp::available);
            (v6.join().unwrap_or(false), up.join().unwrap_or(false))
        });
        let servers: Vec<String> = gachi_net::stun::DEFAULT_SERVERS
            .iter()
            .map(|s| s.to_string())
            .collect();
        let probe = gachi_net::probe(&servers).ok().flatten();
        let link = probe.map_or(gachi_proto::signal::Link::Unknown, |(_, public, _)| {
            crate::link::detect(public)
        });
        (probe, link, ipv6, upnp)
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(
        json!({ "link": crate::link::label(link), "ipv6": ipv6, "nat": nat_kind(probe), "upnp": upnp }),
    )
}

/// What sits between us and the internet, from our local address and the public one STUN
/// saw: `none` (plugged straight into the modem or wall jack: our address is public),
/// `symmetric` (two servers saw us at different ports: every destination gets its own, so
/// peers behind ordinary routers may not get through), `cone` (both saw the same address,
/// or the router kept our port: P2P will be easy), `unknown` (one answer, port changed).
pub(super) fn nat_kind(
    probe: Option<(
        std::net::SocketAddr,
        std::net::SocketAddr,
        gachi_net::stun::Mapping,
    )>,
) -> &'static str {
    use gachi_net::stun::Mapping;
    match probe {
        None => "offline",
        Some((local, public, _)) if local.ip() == public.ip() => "none",
        Some((_, _, Mapping::Varies { .. })) => "symmetric",
        Some((_, _, Mapping::Steady)) => "cone",
        Some((local, public, _)) if local.port() == public.port() => "cone",
        Some(_) => "unknown",
    }
}

#[cfg(test)]
mod nat_tests {
    #[test]
    fn a_public_address_on_the_pc_means_no_router() {
        use gachi_net::stun::Mapping;
        let with = |l: &str, g: &str, m: Mapping| {
            super::nat_kind(Some((l.parse().unwrap(), g.parse().unwrap(), m)))
        };
        let p = |l: &str, g: &str| with(l, g, Mapping::Unknown);
        // two servers agree: fine even though the router changed the port
        assert_eq!(
            with("192.168.0.7:4000", "203.0.113.5:61022", Mapping::Steady),
            "cone"
        );
        assert_eq!(
            with(
                "192.168.0.7:4000",
                "203.0.113.5:61022",
                Mapping::Varies { step: 1 }
            ),
            "symmetric"
        );
        assert_eq!(p("203.0.113.5:4000", "203.0.113.5:4000"), "none");
        assert_eq!(p("192.168.0.7:4000", "203.0.113.5:4000"), "cone");
        assert_eq!(p("192.168.0.7:4000", "203.0.113.5:61022"), "unknown");
        // carrier NAT hands the PC a 100.64/10 address: still a NAT
        assert_eq!(p("100.72.1.9:4000", "203.0.113.5:61022"), "unknown");
        assert_eq!(super::nat_kind(None), "offline");
    }
}
