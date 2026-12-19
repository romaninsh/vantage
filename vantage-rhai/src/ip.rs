//! A client address for scripts: one `Ip` type that always shows its
//! canonical text and may carry the country a trusted proxy reported.

use std::fmt;
use std::net::IpAddr;

use rhai::{Dynamic, Engine, EvalAltResult, ImmutableString};

use crate::host::Vocab;

type Fallible<T> = Result<T, Box<EvalAltResult>>;

/// An address plus the country reported for it. In scripts, text, equality
/// (with an `Ip` or with text) and the stored form all go by the address alone;
/// the Rust `PartialEq` also compares the country. The address is in canonical form: dotted IPv4, RFC 5952
/// IPv6, and an IPv4-mapped IPv6 address as the IPv4 address it wraps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ip {
    addr: IpAddr,
    country: Option<String>,
}

impl Ip {
    /// `country` is kept upper-cased; an empty one is no country.
    pub fn new(addr: IpAddr, country: Option<String>) -> Self {
        Self {
            addr: addr.to_canonical(),
            country: country
                .map(|c| c.trim().to_ascii_uppercase())
                .filter(|c| !c.is_empty()),
        }
    }

    pub fn addr(&self) -> IpAddr {
        self.addr
    }

    pub fn country(&self) -> Option<&str> {
        self.country.as_deref()
    }

    fn network(&self, bits: i64) -> Fallible<Ip> {
        let addr = match self.addr {
            IpAddr::V4(v4) => IpAddr::V4(
                keep_leading(u32::from(v4), bits, 32)
                    .ok_or_else(|| out_of_range(bits, "an IPv4 address", 32))?
                    .into(),
            ),
            IpAddr::V6(v6) => IpAddr::V6(
                keep_leading(u128::from(v6), bits, 128)
                    .ok_or_else(|| out_of_range(bits, "an IPv6 address", 128))?
                    .into(),
            ),
        };
        Ok(Ip {
            addr,
            country: self.country.clone(),
        })
    }
}

impl fmt::Display for Ip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.addr.to_canonical().fmt(f)
    }
}

/// `value` with all but its first `bits` bits cleared; `None` when `bits` is
/// negative or above `width`.
fn keep_leading<T>(value: T, bits: i64, width: u32) -> Option<T>
where
    T: std::ops::BitAnd<Output = T> + std::ops::Not<Output = T> + std::ops::Shl<u32, Output = T>,
    T: Copy + From<u8>,
{
    let bits = u32::try_from(bits).ok().filter(|b| *b <= width)?;
    let host_bits = width - bits;
    if host_bits == width {
        return Some(T::from(0));
    }
    Some(value & (!T::from(0) << host_bits))
}

fn same_as_text(ip: &Ip, text: &str) -> bool {
    text.parse::<IpAddr>()
        .is_ok_and(|other| other.to_canonical() == ip.addr())
}

fn out_of_range(bits: i64, what: &str, width: u32) -> Box<EvalAltResult> {
    format!("network({bits}) is out of range: {what} has {width} bits").into()
}

/// The `Ip` type for scripts. `Host::builder` and `Dates::register_with`
/// register it already, so a host never has to remember it; it is public for
/// an engine built some other way.
///
/// Members: `country` (text or `()`), `is_v4`, `is_v6`, `network(n)`, `==`,
/// `!=`, and text through `to_string()`, interpolation and `+` with a string
/// on either side.
pub struct Ips;

impl Vocab for Ips {
    fn register(&self, engine: &mut Engine) {
        engine.register_type_with_name::<Ip>("Ip");
        engine.register_fn("to_string", |ip: &mut Ip| ip.to_string());
        engine.register_fn("to_debug", |ip: &mut Ip| ip.to_string());

        engine.register_get("country", |ip: &mut Ip| match ip.country() {
            Some(country) => Dynamic::from(country.to_string()),
            None => Dynamic::UNIT,
        });
        engine.register_get("is_v4", |ip: &mut Ip| ip.addr().is_ipv4());
        engine.register_get("is_v6", |ip: &mut Ip| ip.addr().is_ipv6());
        engine.register_fn("network", |ip: &mut Ip, bits: i64| ip.network(bits));

        engine.register_fn("==", |a: Ip, b: Ip| a.addr() == b.addr());
        engine.register_fn("!=", |a: Ip, b: Ip| a.addr() != b.addr());
        engine.register_fn("==", |_: Ip, _: ()| false);
        engine.register_fn("!=", |_: Ip, _: ()| true);
        engine.register_fn("==", |_: (), _: Ip| false);
        engine.register_fn("!=", |_: (), _: Ip| true);
        // A script that compared `request.ip` with text before it was an
        // `Ip` keeps working: the text is read as an address, and text that
        // is not one is never equal.
        engine.register_fn("==", |ip: Ip, text: ImmutableString| {
            same_as_text(&ip, &text)
        });
        engine.register_fn("!=", |ip: Ip, text: ImmutableString| {
            !same_as_text(&ip, &text)
        });
        engine.register_fn("==", |text: ImmutableString, ip: Ip| {
            same_as_text(&ip, &text)
        });
        engine.register_fn("!=", |text: ImmutableString, ip: Ip| {
            !same_as_text(&ip, &text)
        });

        engine.register_fn("+", |ip: Ip, text: ImmutableString| format!("{ip}{text}"));
        engine.register_fn("+", |text: ImmutableString, ip: Ip| format!("{text}{ip}"));
    }
}
