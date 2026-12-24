use std::sync::Arc;

use crate::Qts;

const GETCFG: &str = "/sbin/getcfg";
const PACKAGES: &str = "/etc/config/qpkg.conf";

/// A package as QTS knows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Package {
    pub installed: bool,
    pub enabled: bool,
}

impl Qts {
    /// A value of QTS's settings, or of another file in their form. It is the
    /// default when it cannot be read too.
    pub async fn setting(
        &self,
        section: &str,
        key: &str,
        file: Option<&str>,
        default: &str,
    ) -> String {
        let mut args = vec![section, key, "-d", default];
        if let Some(file) = file {
            args.extend(["-f", file]);
        }
        match self.ask_program(GETCFG, &args).await {
            Ok(said) if said.success() => dcd_compat::text::lossy(&said.stdout).trim().to_owned(),
            _ => default.to_owned(),
        }
    }

    /// The version of QTS, such as "5.2.10". A new one comes with a restart
    /// of the NAS, so it is asked for once.
    pub async fn firmware(&self) -> String {
        const UNKNOWN: &str = "0.0.0";
        if let Some(version) = self.0.firmware.get() {
            return version.clone();
        }
        let version = self.setting("System", "Version", None, UNKNOWN).await;
        if version != UNKNOWN {
            let _ = self.0.firmware.set(version.clone());
        }
        version
    }

    /// The model, such as "TS-x73".
    pub async fn model(&self) -> String {
        self.setting("System", "Model", None, "").await
    }

    /// The name of the NAS.
    pub fn hostname(&self) -> String {
        let name = std::fs::read(self.path("/proc/sys/kernel/hostname")).unwrap_or_default();
        dcd_compat::text::lossy(&name).trim().to_owned()
    }

    pub async fn package(&self, name: &str) -> Package {
        let value = async |key, default| self.setting(name, key, Some(PACKAGES), default).await;
        if value("Install_Path", "").await.is_empty() {
            return Package::default();
        }
        Package {
            installed: true,
            enabled: value("Enable", "FALSE").await.eq_ignore_ascii_case("TRUE"),
        }
    }

    /// The other port `authLogin.cgi` is reached at. Only asked for when the
    /// first one does not answer, and then not again for a minute.
    pub(crate) async fn second_port(&self) -> Option<u16> {
        let clock = Arc::clone(self.clock());
        if let Some((port, until)) = *crate::lock(&self.0.second_port)
            && clock.elapsed() < until
        {
            return port;
        }
        let port = self.setting("Stunnel", "Port", None, "443").await;
        let port = port.parse().ok().filter(|port| *port != 0);
        let until = clock.elapsed() + std::time::Duration::from_secs(60);
        *crate::lock(&self.0.second_port) = Some((port, until));
        port
    }
}
