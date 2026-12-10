//! NetworkManager 命令行参数的拼装与校验。
//!
//! 设置页只负责收集字符串；真正的 `nmcli` 调用在 Linux 桥里。把
//! 「什么算合法的静态 IPv4 / 热点密码」和「该传哪几个参数」放在这里，
//! 是为了能在非 Linux 开发机上跑测试，而不是等到镜像里才发现拼错。

use std::net::Ipv4Addr;

/// 有线静态 IPv4 配置。`gateway` / `dns` 可以为空（表示不动/清空）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StaticIpv4 {
    pub address: String,
    pub prefix: u8,
    pub gateway: String,
    pub dns: String,
}

impl StaticIpv4 {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.address.trim().parse::<Ipv4Addr>().is_err() {
            return Err("IPv4 地址格式不对（例：192.168.1.20）");
        }
        if !(1..=32).contains(&self.prefix) {
            return Err("前缀长度要在 1–32 之间");
        }
        if !self.gateway.trim().is_empty()
            && self.gateway.trim().parse::<Ipv4Addr>().is_err()
        {
            return Err("网关格式不对（例：192.168.1.1）");
        }
        for server in dns_servers(&self.dns) {
            if server.parse::<Ipv4Addr>().is_err() {
                return Err("DNS 里有一个地址格式不对");
            }
        }
        Ok(())
    }
}

/// DNS 输入允许逗号、分号、空格混用；`nmcli` 只认逗号分隔。
pub fn dns_servers(text: &str) -> Vec<String> {
    text.split([',', '，', ';', '；', ' ', '\t'])
        .map(|server| server.trim().to_string())
        .filter(|server| !server.is_empty())
        .collect()
}

/// `nmcli device modify <ifname> …` + `device reapply`。
///
/// 用 device 而不是 connection：用户看到的是「有线：enp3s0」，
/// 连接名却常是「Wired connection 1」，按设备名改不会改错对象。
pub fn static_ipv4_args(interface: &str, config: &StaticIpv4) -> Vec<Vec<String>> {
    let mut modify: Vec<String> = vec![
        "device".into(),
        "modify".into(),
        interface.trim().into(),
        "ipv4.method".into(),
        "manual".into(),
        "ipv4.addresses".into(),
        format!("{}/{}", config.address.trim(), config.prefix),
    ];
    if !config.gateway.trim().is_empty() {
        modify.push("ipv4.gateway".into());
        modify.push(config.gateway.trim().into());
    }
    let dns = dns_servers(&config.dns);
    if !dns.is_empty() {
        modify.push("ipv4.dns".into());
        modify.push(dns.join(","));
    }
    vec![
        modify,
        vec![
            "device".into(),
            "reapply".into(),
            interface.trim().into(),
        ],
    ]
}

/// 改回 DHCP，并清掉我们写过的地址/网关/DNS。
pub fn clear_static_ipv4_args(interface: &str) -> Vec<Vec<String>> {
    vec![
        vec![
            "device".into(),
            "modify".into(),
            interface.trim().into(),
            "ipv4.method".into(),
            "auto".into(),
            "ipv4.addresses".into(),
            String::new(),
            "ipv4.gateway".into(),
            String::new(),
            "ipv4.dns".into(),
            String::new(),
        ],
        vec![
            "device".into(),
            "reapply".into(),
            interface.trim().into(),
        ],
    ]
}

pub fn validate_vpn_name(name: &str) -> Result<(), &'static str> {
    if name.trim().is_empty() {
        return Err("VPN 连接名不能为空");
    }
    if name.contains('\n') || name.contains('\r') {
        return Err("VPN 连接名不能换行");
    }
    Ok(())
}

pub fn vpn_args(name: &str, up: bool) -> Vec<String> {
    vec![
        "connection".into(),
        if up { "up".into() } else { "down".into() },
        name.trim().into(),
    ]
}

// ─────────────────────────────────────────────────────────────────────────────
// 忘记 Wi-Fi / 隐藏 SSID / 802.1X / VPN 导入与新建（缺口 1.5）
//
// 这一层只做「字符串 → nmcli 参数」和输入校验：设置页收什么、桥里执行什么
// 都由这里的测试兜住，镜像里才发现拼错的情况不会再出现。
// ─────────────────────────────────────────────────────────────────────────────

/// `nmcli connection delete id <名>`。
///
/// 用 `id` 而不是 UUID：设置页列出来的是 SSID / 连接名，用户删的也是那个名字。
/// NetworkManager 允许按 id 删，重名时它会报错而不是误删另一条。
pub fn forget_wifi_args(ssid: &str) -> Vec<String> {
    vec!["connection".into(), "delete".into(), "id".into(), ssid.trim().into()]
}

/// SSID 的硬约束：1–32 字节、不能换行（nmcli 会把换行当成两条命令）。
pub fn validate_ssid(ssid: &str) -> Result<(), &'static str> {
    let ssid = ssid.trim();
    if ssid.is_empty() {
        return Err("网络名称不能为空");
    }
    if ssid.len() > 32 {
        return Err("网络名称最长 32 字节");
    }
    if ssid.contains('\n') || ssid.contains('\r') {
        return Err("网络名称不能换行");
    }
    Ok(())
}

/// Wi-Fi 安全类型（设置页的下拉项）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WifiSecurity {
    /// 开放网络
    #[default]
    Open,
    /// WPA2/WPA3 个人版（预共享密钥）
    WpaPsk,
    /// 802.1X 企业网（EAP）
    WpaEnterprise,
}

impl WifiSecurity {
    pub const ALL: [WifiSecurity; 3] = [
        WifiSecurity::Open,
        WifiSecurity::WpaPsk,
        WifiSecurity::WpaEnterprise,
    ];

    /// 写进 `802-11-wireless-security.key-mgmt` 的值；开放网络为 `None`。
    pub fn key_mgmt(self) -> Option<&'static str> {
        match self {
            WifiSecurity::Open => None,
            WifiSecurity::WpaPsk => Some("wpa-psk"),
            WifiSecurity::WpaEnterprise => Some("wpa-eap"),
        }
    }

    /// 设置页里的存储值（`Settings` 只存字符串，改字段不用动序列化）。
    pub fn key(self) -> &'static str {
        match self {
            WifiSecurity::Open => "open",
            WifiSecurity::WpaPsk => "wpa-psk",
            WifiSecurity::WpaEnterprise => "wpa-eap",
        }
    }

    pub fn parse(text: &str) -> Self {
        match text.trim().to_ascii_lowercase().as_str() {
            "wpa-psk" | "wpa2" | "wpa" | "psk" => WifiSecurity::WpaPsk,
            "wpa-eap" | "802.1x" | "eap" | "enterprise" => WifiSecurity::WpaEnterprise,
            _ => WifiSecurity::Open,
        }
    }
}

/// 隐藏 SSID 的连接参数。
///
/// `nmcli device wifi connect` 不接受 `hidden yes`（那是 `connection add` 的
/// 属性），所以隐藏网络必须先用 `connection add` 建一条再 `connection up`。
/// 返回的是「建 + 启」两条命令，调用方按顺序跑。
pub fn hidden_wifi_args(ssid: &str, security: WifiSecurity, password: &str) -> Vec<Vec<String>> {
    let mut add: Vec<String> = vec![
        "connection".into(),
        "add".into(),
        "type".into(),
        "wifi".into(),
        "con-name".into(),
        ssid.trim().into(),
        "ssid".into(),
        ssid.trim().into(),
        "802-11-wireless.hidden".into(),
        "yes".into(),
    ];
    if let Some(key_mgmt) = security.key_mgmt() {
        add.push("wifi-sec.key-mgmt".into());
        add.push(key_mgmt.into());
        if !password.is_empty() {
            add.push("wifi-sec.psk".into());
            add.push(password.into());
        }
    }
    vec![add, vec!["connection".into(), "up".into(), ssid.trim().into()]]
}

/// 个人版 Wi-Fi 的密钥长度：WPA 只认 8–63 个字符（64 位十六进制例外，这里不放开）。
pub fn validate_wifi_secret(security: WifiSecurity, password: &str) -> Result<(), &'static str> {
    if security != WifiSecurity::WpaPsk {
        return Ok(());
    }
    if password.is_empty() {
        return Err("加密网络要填密码");
    }
    if !(8..=63).contains(&password.len()) {
        return Err("WPA 密码要 8–63 个字符");
    }
    Ok(())
}

/// 802.1X 企业网的输入。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnterpriseWifi {
    pub ssid: String,
    /// `peap` / `ttls` / `tls`
    pub eap: String,
    /// 外层身份（匿名身份留空时用这个）
    pub identity: String,
    pub password: String,
    /// CA 证书路径；空 = 不校验（`system-ca-certs no`，和 nmcli 默认一致）
    pub ca_cert: String,
    /// 内层认证：`mschapv2` / `pap` / 空（EAP-TLS 不用）
    pub phase2: String,
}

impl EnterpriseWifi {
    pub fn validate(&self) -> Result<(), &'static str> {
        validate_ssid(&self.ssid)?;
        if !matches!(self.eap.trim().to_ascii_lowercase().as_str(), "peap" | "ttls" | "tls") {
            return Err("EAP 方法只支持 peap / ttls / tls");
        }
        if self.identity.trim().is_empty() {
            return Err("企业网要填身份（用户名）");
        }
        if self.eap.trim().eq_ignore_ascii_case("tls") {
            // EAP-TLS 用证书，不用密码；CA 证书必须给，否则等于不校验。
            if self.ca_cert.trim().is_empty() {
                return Err("EAP-TLS 必须指定 CA 证书");
            }
        } else if self.password.is_empty() {
            return Err("企业网要填密码");
        }
        Ok(())
    }
}

/// `nmcli connection add type wifi-wpa-eap …` + `connection up`。
pub fn enterprise_wifi_args(config: &EnterpriseWifi) -> Vec<Vec<String>> {
    let mut add: Vec<String> = vec![
        "connection".into(),
        "add".into(),
        "type".into(),
        "wifi".into(),
        "con-name".into(),
        config.ssid.trim().into(),
        "ssid".into(),
        config.ssid.trim().into(),
        "wifi-sec.key-mgmt".into(),
        "wpa-eap".into(),
        "802-1x.eap".into(),
        config.eap.trim().to_ascii_lowercase(),
        "802-1x.identity".into(),
        config.identity.trim().into(),
    ];
    if !config.password.is_empty() {
        add.push("802-1x.password".into());
        add.push(config.password.clone());
    }
    if !config.ca_cert.trim().is_empty() {
        add.push("802-1x.ca-cert".into());
        add.push(config.ca_cert.trim().into());
    } else {
        add.push("802-1x.system-ca-certs".into());
        add.push("no".into());
    }
    if !config.phase2.trim().is_empty() {
        add.push("802-1x.phase2-auth".into());
        add.push(config.phase2.trim().to_ascii_lowercase());
    }
    vec![
        add,
        vec!["connection".into(), "up".into(), config.ssid.trim().into()],
    ]
}

/// VPN 导入：只认 OpenVPN 的 `.ovpn` 和 WireGuard 的 `.conf`。
///
/// NetworkManager 的 `connection import` 支持 openvpn / vpnc / pptp；
/// WireGuard 没有 importer，`.conf` 走 `connection add` 的另一条路
/// （见 [`wireguard_args`]），这里先把「能不能导」挡在界面上。
pub fn validate_import_path(path: &str) -> Result<(), &'static str> {
    let path = path.trim();
    if path.is_empty() {
        return Err("先选择要导入的配置文件");
    }
    if path.contains('\n') || path.contains('\r') {
        return Err("路径不能换行");
    }
    let lower = path.to_ascii_lowercase();
    if !(lower.ends_with(".ovpn") || lower.ends_with(".conf")) {
        return Err("只支持 .ovpn（OpenVPN）和 .conf（WireGuard）");
    }
    Ok(())
}

/// 按扩展名选 importer：`.ovpn` → openvpn，`.conf` → wireguard。
pub fn import_vpn_args(path: &str) -> Vec<String> {
    let lower = path.trim().to_ascii_lowercase();
    if lower.ends_with(".conf") {
        // `.conf` 是 WireGuard 的 wg-quick 格式，NetworkManager 直接按文件导入。
        vec![
            "connection".into(),
            "import".into(),
            "type".into(),
            "wireguard".into(),
            "file".into(),
            path.trim().into(),
        ]
    } else {
        vec![
            "connection".into(),
            "import".into(),
            "type".into(),
            "openvpn".into(),
            "file".into(),
            path.trim().into(),
        ]
    }
}

/// 手动新建 WireGuard 隧道。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WireGuardSpec {
    pub name: String,
    /// 本机私钥（`wg genkey` 的输出，44 字符 base64）
    pub private_key: String,
    /// 本机地址，逗号分隔（`10.7.0.2/24`）
    pub address: String,
    pub peer_public_key: String,
    /// `host:port`
    pub endpoint: String,
    /// `0.0.0.0/0, ::/0`
    pub allowed_ips: String,
    /// 持久保活秒数（0 = 不开）
    pub keepalive: u16,
    pub dns: String,
}

impl WireGuardSpec {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.name.trim().is_empty() {
            return Err("隧道名称不能为空");
        }
        if self.private_key.trim().len() < 40 {
            return Err("私钥看起来不完整（应为 44 字符 base64）");
        }
        if self.address.trim().is_empty() {
            return Err("要填本机地址（例如 10.7.0.2/24）");
        }
        if self.peer_public_key.trim().len() < 40 {
            return Err("对端公钥看起来不完整（应为 44 字符 base64）");
        }
        let endpoint = self.endpoint.trim();
        if endpoint.is_empty() || !endpoint.contains(':') {
            return Err("对端地址要写成 主机:端口");
        }
        if self.allowed_ips.trim().is_empty() {
            return Err("要填允许的网段（例如 0.0.0.0/0）");
        }
        Ok(())
    }

    /// AllowedIPs 允许逗号或空格分隔；nmcli 只认分号。
    fn allowed_ips_value(&self) -> String {
        self.allowed_ips
            .split([',', '，', ' ', '\t', ';', '；'])
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(";")
    }
}

/// `nmcli connection add type wireguard …` + `connection up`。
pub fn wireguard_args(spec: &WireGuardSpec) -> Vec<Vec<String>> {
    let name = spec.name.trim();
    let mut add: Vec<String> = vec![
        "connection".into(),
        "add".into(),
        "type".into(),
        "wireguard".into(),
        "con-name".into(),
        name.into(),
        "ifname".into(),
        name.into(),
        "wireguard.private-key".into(),
        spec.private_key.trim().into(),
        "wireguard.peer-routes".into(),
        "yes".into(),
        "ipv4.method".into(),
        "manual".into(),
        "ipv4.addresses".into(),
        spec.address.trim().into(),
    ];
    if !spec.dns.trim().is_empty() {
        add.push("ipv4.dns".into());
        add.push(dns_servers(&spec.dns).join(","));
    }
    add.push("wireguard-peers.public-key".into());
    add.push(spec.peer_public_key.trim().into());
    add.push("wireguard-peers.endpoint".into());
    add.push(spec.endpoint.trim().into());
    add.push("wireguard-peers.allowed-ips".into());
    add.push(spec.allowed_ips_value());
    if spec.keepalive > 0 {
        add.push("wireguard-peers.persistent-keepalive".into());
        add.push(spec.keepalive.to_string());
    }
    vec![add, vec!["connection".into(), "up".into(), name.into()]]
}

/// NetworkManager 的 `Connectivity` 属性值（D-Bus 上的 u32）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connectivity {
    Unknown,
    /// 完全没网
    None,
    /// 连上了，但被门户挡住（酒店 / 机场）
    Portal,
    /// 受限：能到网关，出不去
    Limited,
    /// 完整联网
    Full,
}

impl Connectivity {
    pub fn from_u32(value: u32) -> Self {
        match value {
            1 => Connectivity::None,
            2 => Connectivity::Portal,
            3 => Connectivity::Limited,
            4 => Connectivity::Full,
            _ => Connectivity::Unknown,
        }
    }

    /// 需要引导用户去登录页。
    pub fn needs_login(self) -> bool {
        matches!(self, Connectivity::Portal | Connectivity::Limited)
    }
}

/// 门户检测的入口：`nmcli -t -f CONNECTIVITY general` 的输出 → 状态。
///
/// 优先信 NetworkManager 自己的探测（它会请求 `nmcheck.gnome.org`）；没有
/// nmcli / 输出不认时返回 `Unknown`，界面不弹「需要登录」。
pub fn connectivity_from_nmcli(text: &str) -> Connectivity {
    match text.trim().to_ascii_lowercase().as_str() {
        "none" => Connectivity::None,
        "portal" => Connectivity::Portal,
        "limited" => Connectivity::Limited,
        "full" => Connectivity::Full,
        _ => Connectivity::Unknown,
    }
}

pub fn validate_hotspot(ssid: &str, password: &str) -> Result<(), &'static str> {
    let ssid = ssid.trim();
    if ssid.is_empty() {
        return Err("热点名称不能为空");
    }
    if ssid.len() > 32 {
        return Err("热点名称最长 32 字节");
    }
    if !password.is_empty() && !(8..=63).contains(&password.len()) {
        return Err("WPA 密码要 8–63 个字符（留空则是开放热点）");
    }
    Ok(())
}

/// `nmcli device wifi hotspot …`：密码留空表示开放热点。
pub fn hotspot_args(ssid: &str, password: &str) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "device".into(),
        "wifi".into(),
        "hotspot".into(),
        "ssid".into(),
        ssid.trim().into(),
    ];
    if !password.is_empty() {
        args.push("password".into());
        args.push(password.into());
    }
    args
}

pub fn stop_hotspot_args() -> Vec<String> {
    // `nmcli device wifi hotspot` 创建的连接固定叫 Hotspot。
    vec![
        "connection".into(),
        "down".into(),
        "Hotspot".into(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_ipv4_is_validated_before_touching_nmcli() {
        let good = StaticIpv4 {
            address: "192.168.1.20".into(),
            prefix: 24,
            gateway: "192.168.1.1".into(),
            dns: "1.1.1.1, 8.8.8.8".into(),
        };
        assert_eq!(good.validate(), Ok(()));

        let mut bad = good.clone();
        bad.address = "192.168.1".into();
        assert!(bad.validate().is_err());

        let mut bad_prefix = good.clone();
        bad_prefix.prefix = 0;
        assert!(bad_prefix.validate().is_err());

        let mut bad_dns = good.clone();
        bad_dns.dns = "1.1.1.1, nope".into();
        assert!(bad_dns.validate().is_err());

        // 网关/DNS 留空是合法的：只改地址，不碰默认路由。
        let minimal = StaticIpv4 {
            address: "10.0.0.5".into(),
            prefix: 8,
            ..StaticIpv4::default()
        };
        assert_eq!(minimal.validate(), Ok(()));
    }

    #[test]
    fn static_ipv4_args_use_device_not_connection_name() {
        let config = StaticIpv4 {
            address: "10.0.0.5".into(),
            prefix: 24,
            gateway: "10.0.0.1".into(),
            dns: "1.1.1.1 8.8.8.8".into(),
        };
        let args = static_ipv4_args("enp3s0", &config);
        assert_eq!(args.len(), 2);
        assert_eq!(&args[0][0..3], &["device", "modify", "enp3s0"]);
        assert!(args[0].contains(&"manual".to_string()));
        assert!(args[0].contains(&"10.0.0.5/24".to_string()));
        assert!(args[0].contains(&"10.0.0.1".to_string()));
        assert!(args[0].contains(&"1.1.1.1,8.8.8.8".to_string()));
        assert_eq!(&args[1][0..3], &["device", "reapply", "enp3s0"]);

        let clear = clear_static_ipv4_args("enp3s0");
        assert!(clear[0].contains(&"auto".to_string()));
    }

    #[test]
    fn vpn_and_hotspot_arguments_are_quoted_as_separate_values() {
        assert!(validate_vpn_name("  ").is_err());
        assert_eq!(
            vpn_args("Work VPN", true),
            vec!["connection", "up", "Work VPN"]
        );
        assert_eq!(
            vpn_args("Work VPN", false),
            vec!["connection", "down", "Work VPN"]
        );

        assert!(validate_hotspot("Aqua", "short").is_err());
        assert!(validate_hotspot("", "12345678").is_err());
        assert_eq!(validate_hotspot("Aqua", ""), Ok(()));
        assert_eq!(
            hotspot_args("Aqua", ""),
            vec!["device", "wifi", "hotspot", "ssid", "Aqua"]
        );
        assert!(hotspot_args("Aqua", "12345678").contains(&"12345678".to_string()));
        assert_eq!(stop_hotspot_args(), vec!["connection", "down", "Hotspot"]);
    }

    #[test]
    fn forgetting_a_wifi_deletes_by_connection_id() {
        assert_eq!(
            forget_wifi_args("  Home 5G "),
            vec!["connection", "delete", "id", "Home 5G"]
        );
        assert!(validate_ssid("").is_err());
        assert!(validate_ssid("a\nb").is_err());
        assert_eq!(validate_ssid("Cafe"), Ok(()));
    }

    #[test]
    fn hidden_wifi_adds_a_hidden_profile_then_brings_it_up() {
        let commands = hidden_wifi_args("Corp", WifiSecurity::WpaPsk, "12345678");
        assert_eq!(commands.len(), 2);
        let add = &commands[0];
        assert_eq!(&add[0..3], &["connection", "add", "type"]);
        assert!(add.contains(&"802-11-wireless.hidden".to_string()));
        assert!(add.contains(&"yes".to_string()));
        assert!(add.contains(&"wpa-psk".to_string()));
        assert!(add.contains(&"12345678".to_string()));
        assert_eq!(commands[1], vec!["connection", "up", "Corp"]);

        // 开放网络不写 WPA 属性。
        let open = hidden_wifi_args("Free", WifiSecurity::Open, "");
        assert!(!open[0].contains(&"wifi-sec.key-mgmt".to_string()));

        assert!(validate_wifi_secret(WifiSecurity::WpaPsk, "short").is_err());
        assert!(validate_wifi_secret(WifiSecurity::WpaPsk, "").is_err());
        assert_eq!(validate_wifi_secret(WifiSecurity::Open, ""), Ok(()));
        assert_eq!(validate_wifi_secret(WifiSecurity::WpaPsk, "12345678"), Ok(()));
    }

    #[test]
    fn enterprise_wifi_requires_identity_and_certificates_when_tls() {
        let mut config = EnterpriseWifi {
            ssid: "Corp".into(),
            eap: "peap".into(),
            identity: "bob".into(),
            password: "secret".into(),
            ..EnterpriseWifi::default()
        };
        assert_eq!(config.validate(), Ok(()));

        let args = enterprise_wifi_args(&config);
        let add = &args[0];
        assert!(add.contains(&"wpa-eap".to_string()));
        assert!(add.contains(&"peap".to_string()));
        assert!(add.contains(&"bob".to_string()));
        assert!(add.contains(&"no".to_string()), "没有 CA 时显式关掉校验");

        config.identity = " ".into();
        assert!(config.validate().is_err());

        config.identity = "bob".into();
        config.eap = "tls".into();
        config.password.clear();
        assert!(config.validate().is_err(), "TLS 必须有 CA");
        config.ca_cert = "/etc/ssl/corp.pem".into();
        assert_eq!(config.validate(), Ok(()));
        assert!(
            enterprise_wifi_args(&config)[0].contains(&"/etc/ssl/corp.pem".to_string())
        );

        config.eap = "leap".into();
        assert!(config.validate().is_err(), "不支持的 EAP 要挡住");
    }

    #[test]
    fn vpn_import_picks_the_importer_from_the_extension() {
        assert_eq!(
            import_vpn_args("/home/u/work.ovpn"),
            vec!["connection", "import", "type", "openvpn", "file", "/home/u/work.ovpn"]
        );
        assert_eq!(
            import_vpn_args("/home/u/wg.conf"),
            vec!["connection", "import", "type", "wireguard", "file", "/home/u/wg.conf"]
        );
        assert!(validate_import_path("").is_err());
        assert!(validate_import_path("/tmp/a.txt").is_err());
        assert!(validate_import_path("/tmp/a\n.ovpn").is_err());
        assert_eq!(validate_import_path("/tmp/work.ovpn"), Ok(()));
    }

    #[test]
    fn wireguard_profiles_are_built_from_a_validated_spec() {
        let mut spec = WireGuardSpec {
            name: "wg0".into(),
            private_key: "a".repeat(44),
            address: "10.7.0.2/24".into(),
            peer_public_key: "b".repeat(44),
            endpoint: "vpn.example.com:51820".into(),
            allowed_ips: "0.0.0.0/0, ::/0".into(),
            keepalive: 25,
            dns: "10.7.0.1".into(),
        };
        assert_eq!(spec.validate(), Ok(()));

        let args = wireguard_args(&spec);
        assert_eq!(args.len(), 2);
        let add = &args[0];
        assert_eq!(&add[0..3], &["connection", "add", "type"]);
        assert!(add.contains(&"wireguard".to_string()));
        assert!(add.contains(&"0.0.0.0/0;::/0".to_string()), "{add:?}");
        assert!(add.contains(&"25".to_string()));
        assert_eq!(args[1], vec!["connection", "up", "wg0"]);

        spec.endpoint = "vpn.example.com".into();
        assert!(spec.validate().is_err());
        spec.endpoint = "vpn.example.com:51820".into();
        spec.allowed_ips.clear();
        assert!(spec.validate().is_err());
        spec.allowed_ips = "0.0.0.0/0".into();
        spec.private_key = "short".into();
        assert!(spec.validate().is_err());
    }

    #[test]
    fn captive_portal_states_come_from_networkmanager() {
        assert_eq!(connectivity_from_nmcli("full\n"), Connectivity::Full);
        assert_eq!(connectivity_from_nmcli("portal"), Connectivity::Portal);
        assert_eq!(connectivity_from_nmcli("none"), Connectivity::None);
        assert_eq!(connectivity_from_nmcli("limited"), Connectivity::Limited);
        assert_eq!(connectivity_from_nmcli("???"), Connectivity::Unknown);
        assert_eq!(Connectivity::from_u32(2), Connectivity::Portal);
        assert_eq!(Connectivity::from_u32(9), Connectivity::Unknown);

        assert!(Connectivity::Portal.needs_login());
        assert!(Connectivity::Limited.needs_login());
        assert!(!Connectivity::Full.needs_login());
        assert!(!Connectivity::None.needs_login());
    }
}
