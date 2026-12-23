//! The proxy the launcher's requests go through: the one the environment names (`HTTPS_PROXY`, `ALL_PROXY`, with
//! `NO_PROXY`), else Windows' own setting. The builder's downloads read the same two (`proxy_args` in Longshot's
//! `build-core/src/curl.rs`). ureq's `win-system-proxy` is not used: it takes no setting per scheme
//! (`http=...;https=...`) and no machine-wide one.
use anyhow::{Context, Result};
use ureq::Proxy;

/// Windows' own proxy setting (Settings, Network & internet, Proxy) while it is on.
#[derive(Clone)]
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
struct Setting {
    server: String,
    /// The addresses it is not used for.
    exceptions: String,
}

/// The setting in effect for this user, a machine-wide one included. A setup script (PAC) is not read.
#[cfg(windows)]
fn windows_setting() -> Option<Setting> {
    use windows_sys::{
        Win32::{
            Foundation::GlobalFree,
            Networking::WinHttp::{
                WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WinHttpGetIEProxyConfigForCurrentUser,
            },
        },
        core::PWSTR,
    };
    /// The text at `at`, which Windows allocated for the caller, freed here.
    fn take(at: PWSTR) -> Option<String> {
        if at.is_null() {
            return None;
        }
        // SAFETY: Windows gave a string ending in 0, the caller's to read and free, and nothing uses it after this.
        unsafe {
            let length = (0..).take_while(|&i| *at.add(i) != 0).count();
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(at, length));
            GlobalFree(at.cast());
            Some(text)
        }
    }
    let mut config = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
    // SAFETY: config is a valid place for the answer.
    if unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut config) } == 0 {
        return None;
    }
    take(config.lpszAutoConfigUrl);
    let (server, exceptions) = (take(config.lpszProxy), take(config.lpszProxyBypass));
    Some(Setting {
        server: server?,
        exceptions: exceptions.unwrap_or_default(),
    })
}

#[cfg(not(windows))]
fn windows_setting() -> Option<Setting> {
    None
}

/// The proxy for the launcher's requests, with the addresses it is not used for; None: direct. Read for every request, so
/// one turned on or off while the launcher is open counts from the next.
pub(crate) fn current() -> Result<Option<Proxy>> {
    #[cfg(test)]
    if let Some(given) = tests::given() {
        return pick(None, Some(given));
    }
    pick(Proxy::try_from_env(), windows_setting())
}

fn pick(env: Option<Proxy>, windows: Option<Setting>) -> Result<Option<Proxy>> {
    match (env, windows) {
        (None, Some(setting)) => setting.proxy().context(
            "The proxy set in Windows has an address that is not valid. Check it in Windows' Settings, Network & internet, Proxy.",
        ),
        (env, _) => Ok(env),
    }
}

/// ` through the proxy <host>:<port>` for an error about `url`, never the proxy's user or password; empty when the
/// request went direct.
pub(crate) fn named(proxy: Option<&Proxy>, url: &str) -> String {
    let direct = |proxy: &Proxy| url.parse().is_ok_and(|uri| proxy.is_no_proxy(&uri));
    proxy.filter(|p| !direct(p)).map_or_else(String::new, |p| {
        format!(" through the proxy {}:{}", p.host(), p.port())
    })
}

impl Setting {
    /// The server for HTTPS (all of the launcher's requests), by Windows' rules: one for every scheme, or one per scheme
    /// (`http=...;https=...;socks=...`), where SOCKS serves a scheme with none of its own and one for `http` alone
    /// leaves HTTPS direct.
    fn server(&self) -> Option<String> {
        let of_scheme = |scheme: &str| {
            entries(&self.server)
                .filter_map(|entry| entry.split_once('='))
                .find(|(name, at)| name.eq_ignore_ascii_case(scheme) && !at.is_empty())
                .map(|(_, at)| at.to_owned())
        };
        let any_scheme = || {
            entries(&self.server)
                .find(|entry| !entry.contains('='))
                .map(str::to_owned)
        };
        // (Windows means version 4; 4a differs in leaving the server's name to the proxy, which may be alone in
        // reaching an answer for it)
        let socks = || {
            let at = of_scheme("socks")?;
            Some(if at.contains("://") {
                at
            } else {
                format!("socks4a://{at}")
            })
        };
        of_scheme("https").or_else(any_scheme).or_else(socks)
    }

    /// ureq checks the exceptions for each address it asks, a redirect's too. It takes a `*` at an end of one only, and
    /// `<local>` (names without a dot) as a name: no request of the launcher's is to such a name.
    fn proxy(&self) -> Result<Option<Proxy>, ureq::Error> {
        let Some(server) = self.server() else {
            return Ok(None);
        };
        let server = Proxy::new(&server)?;
        // (ureq takes port 80 for one out of range)
        if url::Url::parse(&server.uri().to_string()).is_err() {
            return Err(ureq::Error::InvalidProxyUrl);
        }
        let mut proxy = Proxy::builder(server.protocol())
            .host(server.host())
            .port(server.port());
        if let Some(name) = server.username() {
            proxy = proxy.username(name);
        }
        if let Some(password) = server.password() {
            proxy = proxy.password(password);
        }
        entries(&self.exceptions)
            .fold(proxy, |proxy, exception| proxy.no_proxy(exception))
            .build()
            .map(Some)
    }
}

/// The entries of a setting's list, which `;` or spaces separate.
fn entries(list: &str) -> impl Iterator<Item = &str> {
    list.split([';', ' ']).filter(|entry| !entry.is_empty())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{
        cell::RefCell,
        io::{BufRead, BufReader, Write},
        net::{TcpListener, TcpStream},
    };

    thread_local! {
        /// Windows' setting for this test's requests, in place of the PC's own and of the environment's.
        static GIVEN: RefCell<Option<Setting>> = const { RefCell::new(None) };
    }

    pub(super) fn given() -> Option<Setting> {
        GIVEN.with_borrow(Clone::clone)
    }

    fn setting(server: &str, exceptions: &str) -> Setting {
        Setting {
            server: server.into(),
            exceptions: exceptions.into(),
        }
    }

    fn give(server: &str) {
        GIVEN.set(Some(setting(server, "<local>")));
    }

    /// What `request` asks of a proxy set in Windows, which refuses every connection: the first line of each.
    pub(crate) fn asked_of_proxy(request: impl FnOnce()) -> Vec<String> {
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = proxy.local_addr().unwrap();
        give(&address.to_string());
        let served = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for stream in proxy.incoming() {
                let mut stream = stream.unwrap();
                let head: Vec<String> = BufReader::new(stream.try_clone().unwrap())
                    .lines()
                    .map_while(|line| line.ok().filter(|l| !l.is_empty()))
                    .collect();
                // (a connection that asks nothing is this test's own, to stop)
                let Some(first) = head.into_iter().next() else {
                    break;
                };
                asked.push(first);
                let _ = stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n");
            }
            asked
        });
        request();
        drop(TcpStream::connect(address));
        served.join().unwrap()
    }

    #[test]
    fn requests_go_through_the_proxy_set_in_windows() {
        let asked = asked_of_proxy(|| {
            assert!(crate::update::open("https://release.invalid/builder").is_err());
        });
        assert!(
            asked
                .iter()
                .any(|line| line == "CONNECT release.invalid:443 HTTP/1.1"),
            "a release's download did not go through the proxy: {asked:?}"
        );
        let asked = asked_of_proxy(|| {
            let time = std::time::Duration::from_secs(5);
            assert!(crate::mfg::fetch("https://page.invalid/list", time).is_err());
        });
        assert_eq!(asked, ["CONNECT page.invalid:443 HTTP/1.1"]);
    }

    #[test]
    fn a_failed_connection_names_the_proxy_it_went_through() {
        let closed = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        give(&format!("http://user:secret@{closed}"));
        let error = crate::update::open("https://release.invalid/builder")
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with(&format!(
                "Could not connect to release.invalid through the proxy {closed} ("
            )),
            "{error}"
        );
        assert!(
            !error.contains("user") && !error.contains("secret"),
            "{error}"
        );
    }

    #[test]
    fn the_server_set_in_windows_is_taken_as_windows_does_for_https() {
        for (server, expected) in [
            ("127.0.0.1:10809", Some("http://127.0.0.1:10809")),
            ("http://proxy.lan:8080", Some("http://proxy.lan:8080")),
            ("[::1]:8080", Some("http://[::1]:8080")),
            ("http=a:1;https=b:2;socks=c:3", Some("http://b:2")),
            ("HTTPS=b:2 http=a:1", Some("http://b:2")),
            ("http=a:1;socks=c:3", Some("socks4a://c:3")),
            ("socks=socks5://c:3", Some("socks5://c:3")),
            ("http=a:1", None),
            ("https=", None),
            ("", None),
        ] {
            let proxy = pick(None, Some(setting(server, ""))).unwrap();
            let proxy = proxy.map(|p| p.uri().to_string().to_lowercase());
            let proxy = proxy.as_deref().map(|p| p.trim_end_matches('/'));
            assert_eq!(proxy, expected, "{server}");
        }
    }

    #[test]
    fn a_proxy_keeps_its_user_and_password() {
        let proxy = setting("http://user:p%40ss@proxy.lan:8080", "").proxy();
        let proxy = proxy.unwrap().unwrap();
        assert_eq!(proxy.username(), Some("user"));
        assert_eq!(proxy.password(), Some("p@ss"));
    }

    #[test]
    fn an_address_that_is_not_valid_is_an_error_not_a_direct_request() {
        give("http://user:secret@proxy.lan:99999");
        let error = crate::update::open("https://release.invalid/builder").unwrap_err();
        let error = format!("{error:#}");
        assert!(error.starts_with("The proxy set in Windows"), "{error}");
        assert!(!error.contains("secret"), "{error}");
    }

    #[test]
    fn exceptions_are_checked_for_each_address() {
        let exceptions = "localhost; GitHub.com;*.magicbean.dev;10.*;<local>";
        let proxy = setting("p:1", exceptions).proxy().unwrap().unwrap();
        for (url, direct) in [
            ("https://github.com/x", true),
            // (where GitHub's downloads redirect to)
            ("https://release-assets.githubusercontent.com/x", false),
            ("https://git.magicbean.dev/x", true),
            ("https://magicbean.dev.example/x", false),
            ("https://10.1.2.3/x", true),
            ("https://110.1.2.3/x", false),
        ] {
            assert_eq!(proxy.is_no_proxy(&url.parse().unwrap()), direct, "{url}");
        }
        let all = setting("p:1", "*").proxy().unwrap().unwrap();
        assert!(all.is_no_proxy(&"https://github.com/x".parse().unwrap()));
    }

    #[test]
    fn the_environments_proxy_comes_before_windows() {
        let host = |env| {
            let proxy = pick(env, Some(setting("windows:1", ""))).unwrap();
            proxy.map(|p| p.host().to_owned())
        };
        assert_eq!(host(Proxy::new("env:2").ok()).as_deref(), Some("env"));
        assert_eq!(host(None).as_deref(), Some("windows"));
        assert!(pick(None, None).unwrap().is_none());
    }

    #[test]
    fn an_error_names_no_proxy_for_a_host_the_environment_excepts() {
        let proxy = Proxy::builder(ureq::ProxyProtocol::Http)
            .host("proxy.lan")
            .port(8080)
            .no_proxy("git.magicbean.dev")
            .build()
            .ok();
        assert_eq!(named(proxy.as_ref(), "https://git.magicbean.dev/x"), "");
        assert_eq!(
            named(proxy.as_ref(), "https://github.com/x"),
            " through the proxy proxy.lan:8080"
        );
        assert_eq!(named(None, "https://github.com/x"), "");
    }
}
