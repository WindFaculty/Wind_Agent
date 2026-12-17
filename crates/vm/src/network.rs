//! Dựng `NetworkConfig` của nvx từ preset (đợt V1, port từ `vmctl` P8).
//!
//! - `Default`: egress mở, ingress chặn, host-loopback dạng outbound nhưng
//!   deny gateway trên mọi cổng TCP/UDP trừ DNS (53) và cổng gateway của
//!   phiên. Deny-list gồm dải LAN, link-local, metadata, multicast và IPv6
//!   nội bộ; ngoại lệ duy nhất trong `10/8` là chính gateway + guest của
//!   lưới ảo (để DNS sống).
//! - `ProxyOnly`: egress mặc định deny qua proxy endpoint của host. NVX từ
//!   chối gộp proxy với egress-mở/kèm deny-rule, nên preset này không thêm
//!   deny-rule nào; lỗi của nvx (nếu có) được trả nguyên văn.
//! - `Offline`: egress và ingress đều deny.

use nvx::host::config::NetworkConfig;
use nvx::host::network::{
    Access, Destination, EgressRule, HostLoopback, NetworkPolicy, NetworkProxy, Protocol,
};
use nvx::net::Ipv4Cidr;

use crate::error::{VmError, VmResult};
use crate::spec::{VmNetworkPreset, VmSpec};

/// Lưới guest mặc định (giống PoC P1–P8).
pub const GUEST_NETWORK_CIDR: &str = "10.0.0.2/24";

fn gateway_of(guest: Ipv4Cidr) -> std::net::Ipv4Addr {
    let a = u32::from(guest.address());
    let mask = u32::MAX << (32 - u32::from(guest.prefix_len()));
    std::net::Ipv4Addr::from((a & mask) + 1)
}

fn ipv6_gw_of(gw4: std::net::Ipv4Addr) -> String {
    // fd00::/96 nhúng IPv4 gateway ở 32 bit thấp (doc 3.5.1 của nvx).
    format!(
        "fd00::{:x}:{:x}",
        (u32::from(gw4) >> 16) & 0xffff,
        u32::from(gw4) & 0xffff
    )
}

/// Danh sách deny mặc định: LAN + metadata + multicast + IPv6 nội bộ.
fn deny_preset_rules(guest: Ipv4Cidr, gw4: std::net::Ipv4Addr) -> Vec<EgressRule> {
    let ga = u32::from(guest.address());
    let in10 = (ga >> 24) == 10;
    let gw6 = ipv6_gw_of(gw4);
    let preset: Vec<(&str, Vec<String>)> = vec![
        (
            "10.0.0.0/8",
            if in10 {
                vec![format!("{gw4}/32"), format!("{}/32", guest.address())]
            } else {
                vec![]
            },
        ),
        ("100.64.0.0/10", vec![]),
        ("169.254.0.0/16", vec![]),
        ("172.16.0.0/12", vec![]),
        ("192.168.0.0/16", vec![]),
        ("224.0.0.0/4", vec![]),
        ("255.255.255.255/32", vec![]),
        ("fc00::/7", vec![format!("{gw6}/128")]),
        ("fe80::/10", vec![]),
        ("ff00::/8", vec![]),
    ];
    preset
        .into_iter()
        .map(|(cidr, except)| EgressRule {
            to: vec![Destination {
                cidr: cidr.to_string(),
                except,
            }],
            ports: vec![],
        })
        .collect()
}

/// Deny gateway trên mọi khoảng cổng TCP/UDP nằm ngoài `except` (P8 T3).
/// ICMP tới gateway do endpoint tự trả lời, không phải đường host-loopback.
fn gw_port_deny_rules(gw4: std::net::Ipv4Addr, except: &[u16]) -> Vec<EgressRule> {
    let mut ranges: Vec<(u16, u16)> = Vec::new();
    let mut next: u32 = 1;
    for &p in except {
        let p = u32::from(p);
        if p > next {
            ranges.push((next as u16, (p - 1) as u16));
        }
        if p >= next {
            next = p + 1;
        }
    }
    if next <= 65535 {
        ranges.push((next as u16, 65535));
    }
    let gw6 = ipv6_gw_of(gw4);
    let mut out = Vec::new();
    for dest in [format!("{gw4}/32"), format!("{gw6}/128")] {
        for &(lo, hi) in &ranges {
            out.push(EgressRule::to(dest.clone()).on_port_range(Protocol::Any, lo, hi));
        }
    }
    out
}

/// Dựng cấu hình mạng cho một đặc tả. Việc kiểm tra cuối cùng (proxy-only
/// xung đột...) do nvx thực hiện qua `openvmm_arguments`; ở đây ta gọi thử
/// để lỗi nổi lên trước khi tạo bất kỳ thư mục nào.
pub fn build_network(spec: &VmSpec) -> VmResult<Option<NetworkConfig>> {
    let guest = Ipv4Cidr::parse(GUEST_NETWORK_CIDR)
        .map_err(|e| VmError::invalid(format!("lưới guest mặc định không hợp lệ: {e}")))?;
    let gw4 = gateway_of(guest);
    match spec.network {
        VmNetworkPreset::Offline => {
            let mut policy = NetworkPolicy::new(Access::Deny);
            policy.ingress = Access::Deny;
            policy.host_loopback = HostLoopback::Deny;
            validate(&policy)?;
            Ok(Some(NetworkConfig {
                guest_network: Some(guest),
                policy,
            }))
        }
        VmNetworkPreset::ProxyOnly => {
            let port = spec
                .proxy_port
                .ok_or_else(|| VmError::invalid("preset proxy_only cần cổng proxy của host"))?;
            if port == 53 {
                return Err(VmError::invalid("cổng proxy không được là 53 (cổng DNS)"));
            }
            let policy = NetworkPolicy::proxy_only(NetworkProxy::new(port));
            validate(&policy)?;
            Ok(Some(NetworkConfig {
                guest_network: Some(guest),
                policy,
            }))
        }
        VmNetworkPreset::Default => {
            let mut policy = NetworkPolicy::new(Access::Allow);
            policy.ingress = Access::Deny;
            // Outbound + deny-theo-cổng ở dưới = chỉ (DNS + gateway-của-phiên)
            // ra được host loopback; xem P8 T3.
            policy.host_loopback = HostLoopback::Outbound;
            for rule in deny_preset_rules(guest, gw4) {
                policy = policy.with_deny(rule);
            }
            let mut except: Vec<u16> = vec![53];
            if let Some(p) = spec.gateway_port {
                except.push(p);
            }
            if let Some(p) = spec.screen_port {
                except.push(p);
            }
            if let Some(p) = spec.guestd_port {
                except.push(p);
            }
            except.sort_unstable();
            except.dedup();
            for rule in gw_port_deny_rules(gw4, &except) {
                policy = policy.with_deny(rule);
            }
            validate(&policy)?;
            Ok(Some(NetworkConfig {
                guest_network: Some(guest),
                policy,
            }))
        }
    }
}

fn validate(policy: &NetworkPolicy) -> VmResult<()> {
    nvx::host::network::openvmm_arguments(Some(policy), GUEST_NETWORK_CIDR)
        .map_err(VmError::from)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_default_chan_lan_va_giu_dns() {
        let spec = VmSpec {
            gateway_port: Some(18081),
            ..VmSpec::default()
        };
        let net = build_network(&spec).expect("build").expect("có mạng");
        assert_eq!(net.policy.egress, Access::Allow);
        assert_eq!(net.policy.ingress, Access::Deny);
        assert_eq!(net.policy.host_loopback, HostLoopback::Outbound);
        // Có chặn 192.168/16 và chặn gateway theo cổng (nhiều khoảng).
        let cidrs: Vec<&str> = net
            .policy
            .deny
            .rules
            .iter()
            .flat_map(|r| r.to.iter().map(|d| d.cidr.as_str()))
            .collect();
        assert!(cidrs.contains(&"192.168.0.0/16"));
        assert!(cidrs.contains(&"169.254.0.0/16"));
        assert!(cidrs.iter().filter(|c| **c == "10.0.0.1/32").count() >= 2);
    }

    #[test]
    fn preset_offline_deny_het() {
        let spec = VmSpec {
            network: VmNetworkPreset::Offline,
            ..VmSpec::default()
        };
        let net = build_network(&spec).expect("build").expect("có mạng");
        assert_eq!(net.policy.egress, Access::Deny);
        assert_eq!(net.policy.ingress, Access::Deny);
    }

    #[test]
    fn preset_proxy_can_cong_va_khong_phai_53() {
        let spec = VmSpec {
            network: VmNetworkPreset::ProxyOnly,
            proxy_port: None,
            ..VmSpec::default()
        };
        assert!(build_network(&spec).is_err());
        let spec53 = VmSpec {
            network: VmNetworkPreset::ProxyOnly,
            proxy_port: Some(53),
            ..VmSpec::default()
        };
        assert!(build_network(&spec53).is_err());
        let ok = VmSpec {
            network: VmNetworkPreset::ProxyOnly,
            proxy_port: Some(18080),
            ..VmSpec::default()
        };
        let net = build_network(&ok).expect("build").expect("có mạng");
        assert_eq!(net.policy.proxy.map(|p| p.port), Some(18080));
    }
}
