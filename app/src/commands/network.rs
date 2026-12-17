//! The network check of the settings screen.

use super::*;

/// Reachability (STUN) + whether our public port matches the local one (a hint that P2P
/// will be easy), IPv6 and UPnP. Read-only: nothing is mapped on the router here.
///
/// Looked at as a room is entered: not through the network adapters unticked in the
/// settings. It used to look through all of them, and said that direct connections work
/// on a PC whose way out to the internet was unticked, where a room gets no public
/// address at all.
#[tauri::command]
pub async fn check_network(state: State<'_, AppState>) -> Result<Value, String> {
    let off = state.settings.lock().unwrap().adapters_off.clone();
    let (probe, link, ipv6, router, out_off) = tauri::async_runtime::spawn_blocking(move || {
        let (ipv6, router) = std::thread::scope(|s| {
            let v6 = s.spawn(|| gachi_net::has_ipv6(&off));
            let up = s.spawn(|| gachi_net::upnp::ask(&off));
            (v6.join().unwrap_or(false), up.join().unwrap_or_default())
        });
        let servers: Vec<String> = gachi_net::stun::DEFAULT_SERVERS
            .iter()
            .map(|s| s.to_string())
            .collect();
        let probe = gachi_net::probe(&servers, &off).ok().flatten();
        // (no answer: for being offline, or for the way out being unticked?)
        let out_off = probe.is_none() && way_out_is_off(&gachi_net::adapters::list(), &off);
        (probe, crate::link::detect(&off), ipv6, router, out_off)
    })
    .await
    .map_err(|e| e.to_string())?;
    let nat = if out_off {
        "adapter_off"
    } else {
        nat_kind(probe)
    };
    Ok(json!({
        "link": crate::link::label(link),
        "ipv6": ipv6,
        "nat": nat,
        "upnp": router.opens,
        "above": above_router(router.outside),
    }))
}

/// What is above our router, from the address it says it has on the outside: `none` (the
/// internet, or the router did not say), `router` (another router has it behind it: a
/// port it opens is open to that one's network only), `carrier` (the carrier shares one
/// public address among its customers: nothing opened here is reached from outside).
fn above_router(outside: Option<std::net::IpAddr>) -> &'static str {
    use gachi_net::upnp::Above;
    match outside.map(Above::of) {
        Some(Above::Router) => "router",
        Some(Above::Carrier) => "carrier",
        Some(Above::Internet) | None => "none",
    }
}

/// The adapter the internet is reached through is one of those unticked in the settings
/// (`off`, by name). A STUN server is then asked through another adapter that leads out
/// as well; with none, or no answer that way either, the check says why.
fn way_out_is_off(cards: &[gachi_net::adapters::Adapter], off: &[String]) -> bool {
    cards.iter().any(|c| c.internet && off.contains(&c.name))
}

/// This PC's network adapters, for the settings' list (see `gachi_net::adapters`): the
/// name each is kept by, what it is, whether the internet is reached through it, and
/// whether gachi goes out through it in place of that one (unticked in the settings,
/// with this one leading out as well). Not their addresses: the page has no use for them.
#[tauri::command]
pub async fn list_adapters(state: State<'_, AppState>) -> Result<Value, String> {
    let off = state.settings.lock().unwrap().adapters_off.clone();
    let (cards, instead) = tauri::async_runtime::spawn_blocking(move || {
        let cards = gachi_net::adapters::list();
        let instead = gachi_net::adapters::way_out_instead(&cards, &off);
        (cards, instead)
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(cards
        .iter()
        .map(|c| {
            json!({
                "name": c.name,
                "description": c.description,
                "internet": c.internet,
                "instead": instead.as_deref() == Some(c.name.as_str()),
                // (up without an address: a VPN's adapter while the VPN is off)
                "idle": c.ips.is_empty(),
            })
        })
        .collect())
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
    fn the_way_out_unticked_is_told_from_being_offline() {
        use gachi_net::adapters::Adapter;
        let card = |name: &str, internet| Adapter {
            name: name.into(),
            description: String::new(),
            index: 0,
            ips: Vec::new(),
            internet,
        };
        let cards = [card("Ethernet", true), card("Mesh", false)];
        let off = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert!(!super::way_out_is_off(&cards, &off(&[])));
        assert!(!super::way_out_is_off(&cards, &off(&["Mesh"])));
        assert!(super::way_out_is_off(&cards, &off(&["Mesh", "Ethernet"])));
        // (offline: no adapter is the way out, whatever is unticked)
        let offline = [card("Ethernet", false)];
        assert!(!super::way_out_is_off(&offline, &off(&["Ethernet"])));
    }

    #[test]
    fn a_router_behind_another_or_a_carriers_nat_is_told() {
        let above = |ip: &str| super::above_router(Some(ip.parse().unwrap()));
        assert_eq!(above("203.0.113.7"), "none");
        assert_eq!(above("192.168.0.5"), "router");
        assert_eq!(above("100.72.1.9"), "carrier");
        assert_eq!(super::above_router(None), "none");
    }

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
