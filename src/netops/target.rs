//! Where a proxy engine of the Proxy menu runs on a server, and how commands reach it.
//!
//! An engine (nginx, OpenResty, Caddy, Nginx Proxy Manager, cloudflared) is either installed on the server itself or
//! runs in a Docker/Podman container. In a container its config lives in a folder of the server mounted into it:
//! files are read and written on the server through those mounts, and the engine's own commands (`nginx -t`,
//! `caddy validate`, reload) run inside the container with `docker exec`. detect.rs finds the engines and fills these.
use super::host::{self, Opts};
use super::json::J;
use super::{shq, Out, R};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Engine {
    #[default]
    Nginx,
    OpenResty,
    Caddy,
    Npm,
    Tunnel,
}

impl Engine {
    pub const ALL: [Engine; 5] = [Engine::Nginx, Engine::OpenResty, Engine::Caddy, Engine::Npm, Engine::Tunnel];

    /// The key in settings and in the API ("native" was the old name of nginx).
    pub fn key(self) -> &'static str {
        match self {
            Engine::Nginx => "nginx",
            Engine::OpenResty => "openresty",
            Engine::Caddy => "caddy",
            Engine::Npm => "npm",
            Engine::Tunnel => "tunnel",
        }
    }

    pub fn from_key(k: &str) -> Option<Engine> {
        match k {
            "nginx" | "native" => Some(Engine::Nginx),
            "openresty" => Some(Engine::OpenResty),
            "caddy" => Some(Engine::Caddy),
            "npm" => Some(Engine::Npm),
            "tunnel" => Some(Engine::Tunnel),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Engine::Nginx => "Nginx",
            Engine::OpenResty => "OpenResty",
            Engine::Caddy => "Caddy",
            Engine::Npm => "Nginx Proxy Manager",
            Engine::Tunnel => "Cloudflare Tunnel",
        }
    }
}

/// A folder of the server mounted into a container.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Mount {
    pub host: String,
    pub container: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Place {
    #[default]
    Host,
    Container {
        /// "docker" or "podman"
        runtime: String,
        name: String,
        image: String,
        mounts: Vec<Mount>,
    },
}

/// One engine found on a server.
#[derive(Debug, Clone, Default)]
pub struct Target {
    pub engine: Engine,
    pub place: Place,
    /// the engine's program as it is called where it runs ("nginx", "/usr/local/openresty/bin/openresty", "caddy")
    pub bin: String,
    /// its main config file as the ENGINE sees it (inside the container for a container): nginx.conf, the Caddyfile,
    /// cloudflared's config.yml ("" when it has none, e.g. a dashboard-managed tunnel)
    pub conf: String,
    pub version: String,
    pub running: bool,
    /// it listens on 80 and/or 443 of the server
    pub ports: Vec<u16>,
    /// engine specific facts (NPM: {apiHost, apiPort}; tunnel: {tunnelId, managed: "local"|"remote"}; ...)
    pub extra: J,
}

impl Target {
    /// A stable id for settings and the page: "nginx@host", "caddy@docker:caddy-1".
    pub fn id(&self) -> String {
        match &self.place {
            Place::Host => format!("{}@host", self.engine.key()),
            Place::Container { runtime, name, .. } => format!("{}@{runtime}:{name}", self.engine.key()),
        }
    }

    pub fn in_container(&self) -> bool {
        matches!(self.place, Place::Container { .. })
    }

    /// The server's path of a path the engine sees, through the container's mounts (the longest matching mount
    /// wins). None for a path inside a container that is not mounted: it cannot be edited from outside.
    pub fn host_path(&self, engine_path: &str) -> Option<String> {
        match &self.place {
            Place::Host => Some(engine_path.to_string()),
            Place::Container { mounts, .. } => {
                let m = mounts
                    .iter()
                    .filter(|m| engine_path == m.container || engine_path.starts_with(&format!("{}/", m.container.trim_end_matches('/'))))
                    .max_by_key(|m| m.container.len())?;
                Some(format!("{}{}", m.host.trim_end_matches('/'), &engine_path[m.container.trim_end_matches('/').len()..]))
            }
        }
    }

    /// The engine's path of a server path (the reverse of host_path).
    pub fn engine_path(&self, host_path: &str) -> Option<String> {
        match &self.place {
            Place::Host => Some(host_path.to_string()),
            Place::Container { mounts, .. } => {
                let m = mounts
                    .iter()
                    .filter(|m| host_path == m.host || host_path.starts_with(&format!("{}/", m.host.trim_end_matches('/'))))
                    .max_by_key(|m| m.host.len())?;
                Some(format!("{}{}", m.container.trim_end_matches('/'), &host_path[m.host.trim_end_matches('/').len()..]))
            }
        }
    }

    /// A shell command line that runs `cmd` where the engine runs (as root on the server; in the container through
    /// `<runtime> exec`).
    pub fn wrap(&self, cmd: &str) -> String {
        match &self.place {
            Place::Host => cmd.to_string(),
            Place::Container { runtime, name, .. } => format!("{runtime} exec {} sh -c {}", shq(name), shq(cmd)),
        }
    }

    /// Runs `cmd` where the engine runs, as root.
    pub fn exec(&self, server: &str, cmd: &str, opts: Opts) -> R<Out> {
        let mut o = opts;
        o.root = true;
        host::sh(server, &format!("export PATH=\"/usr/local/openresty/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$PATH\"\n{}", self.wrap(cmd)), o)
    }

    /// For the page and the settings.
    pub fn to_json(&self) -> J {
        let place = match &self.place {
            Place::Host => J::obj().with("kind", J::s("host")),
            Place::Container { runtime, name, image, mounts } => J::obj()
                .with("kind", J::s("container"))
                .with("runtime", J::s(runtime))
                .with("name", J::s(name))
                .with("image", J::s(image))
                .with("mounts", J::Arr(mounts.iter().map(|m| J::obj().with("host", J::s(&m.host)).with("container", J::s(&m.container))).collect())),
        };
        J::obj()
            .with("id", J::Str(self.id()))
            .with("engine", J::s(self.engine.key()))
            .with("label", J::s(self.engine.label()))
            .with("place", place)
            .with("bin", J::s(&self.bin))
            .with("conf", J::s(&self.conf))
            .with("version", J::s(&self.version))
            .with("running", J::Bool(self.running))
            .with("ports", J::Arr(self.ports.iter().map(|p| J::n(*p as f64)).collect()))
            .with("extra", self.extra.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed() -> Target {
        Target {
            engine: Engine::Caddy,
            place: Place::Container {
                runtime: "docker".into(),
                name: "web-caddy".into(),
                image: "caddy:2".into(),
                mounts: vec![Mount { host: "/srv/caddy/conf".into(), container: "/etc/caddy".into() }, Mount { host: "/srv/caddy/sites".into(), container: "/etc/caddy/sites".into() }],
            },
            bin: "caddy".into(),
            conf: "/etc/caddy/Caddyfile".into(),
            ..Default::default()
        }
    }

    #[test]
    fn paths_through_mounts() {
        let t = boxed();
        assert_eq!(t.host_path("/etc/caddy/Caddyfile").as_deref(), Some("/srv/caddy/conf/Caddyfile"));
        assert_eq!(t.host_path("/etc/caddy/sites/a.caddy").as_deref(), Some("/srv/caddy/sites/a.caddy"));
        assert_eq!(t.host_path("/etc/caddyx/a"), None);
        assert_eq!(t.host_path("/data/x"), None);
        assert_eq!(t.engine_path("/srv/caddy/conf/Caddyfile").as_deref(), Some("/etc/caddy/Caddyfile"));
        assert_eq!(t.id(), "caddy@docker:web-caddy");
        assert_eq!(t.wrap("caddy validate"), "docker exec 'web-caddy' sh -c 'caddy validate'");
        let h = Target::default();
        assert_eq!(h.host_path("/etc/nginx/nginx.conf").as_deref(), Some("/etc/nginx/nginx.conf"));
        assert_eq!(h.id(), "nginx@host");
        assert_eq!(Engine::from_key("native"), Some(Engine::Nginx));
    }
}
