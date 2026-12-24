//! The references of XML and HTML: `&amp;`, `&eacute;`, `&#233;`.

use std::collections::HashMap;
use std::sync::LazyLock;

/// The names HTML 4 has for U+00A0 to U+00FF, in this order.
const LATIN: &str = "\
    nbsp iexcl cent pound curren yen brvbar sect uml copy ordf laquo not shy reg macr deg \
    plusmn sup2 sup3 acute micro para middot cedil sup1 ordm raquo frac14 frac12 frac34 iquest \
    Agrave Aacute Acirc Atilde Auml Aring AElig Ccedil Egrave Eacute Ecirc Euml Igrave Iacute \
    Icirc Iuml ETH Ntilde Ograve Oacute Ocirc Otilde Ouml times Oslash Ugrave Uacute Ucirc \
    Uuml Yacute THORN szlig agrave aacute acirc atilde auml aring aelig ccedil egrave eacute \
    ecirc euml igrave iacute icirc iuml eth ntilde ograve oacute ocirc otilde ouml divide \
    oslash ugrave uacute ucirc uuml yacute thorn yuml";

/// Its other names, each behind its character.
const OTHERS: &str = "\
    ŒOElig œoelig ŠScaron šscaron ŸYuml ƒfnof ˆcirc ˜tilde ΑAlpha ΒBeta ΓGamma ΔDelta ΕEpsilon \
    ΖZeta ΗEta ΘTheta ΙIota ΚKappa ΛLambda ΜMu ΝNu ΞXi ΟOmicron ΠPi ΡRho ΣSigma ΤTau ΥUpsilon \
    ΦPhi ΧChi ΨPsi ΩOmega αalpha βbeta γgamma δdelta εepsilon ζzeta ηeta θtheta ιiota κkappa \
    λlambda μmu νnu ξxi οomicron πpi ρrho ςsigmaf σsigma τtau υupsilon φphi χchi ψpsi ωomega \
    ϑthetasym ϒupsih ϖpiv \u{2002}ensp \u{2003}emsp \u{2009}thinsp \u{200c}zwnj \u{200d}zwj \
    \u{200e}lrm \u{200f}rlm \u{2013}ndash \u{2014}mdash \u{2018}lsquo \u{2019}rsquo \
    \u{201a}sbquo \u{201c}ldquo \u{201d}rdquo \u{201e}bdquo \u{2020}dagger \u{2021}Dagger \
    \u{2022}bull \u{2026}hellip \u{2030}permil \u{2032}prime \u{2033}Prime \u{2039}lsaquo \
    \u{203a}rsaquo \u{203e}oline \u{2044}frasl €euro ℑimage ℘weierp ℜreal ™trade ℵalefsym \
    ←larr ↑uarr →rarr ↓darr ↔harr ↵crarr ⇐lArr ⇑uArr ⇒rArr ⇓dArr ⇔hArr ∀forall ∂part ∃exist \
    ∅empty ∇nabla ∈isin ∉notin ∋ni ∏prod ∑sum −minus ∗lowast √radic ∝prop ∞infin ∠ang ∧and ∨or \
    ∩cap ∪cup ∫int ∴there4 ∼sim ≅cong ≈asymp ≠ne ≡equiv ≤le ≥ge ⊂sub ⊃sup ⊄nsub ⊆sube ⊇supe \
    ⊕oplus ⊗otimes ⊥perp ⋅sdot ⌈lceil ⌉rceil ⌊lfloor ⌋rfloor 〈lang 〉rang ◊loz ♠spades ♣clubs \
    ♥hearts ♦diams";

/// The character a reference stands for, without its `&` and `;`. `None` when
/// it is not known, or a character that cannot be in XML.
pub(crate) fn resolve(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let (digits, radix) = match number.strip_prefix('x') {
            Some(digits) => (digits, 16),
            None => (number, 10),
        };
        if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
            return None;
        }
        let code = u32::from_str_radix(digits, radix).ok()?;
        if code > u32::from(char::MAX) {
            return None;
        }
        // Half of a pair is no character
        let c = char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER);
        return is_xml(c).then_some(c);
    }
    static NAMES: LazyLock<HashMap<&str, char>> = LazyLock::new(|| {
        let latin = LATIN.split(' ').zip('\u{a0}'..='\u{ff}');
        let others = OTHERS.split(' ').filter_map(|other| {
            let c = other.chars().next()?;
            Some((&other[c.len_utf8()..], c))
        });
        let xml = [
            ("amp", '&'),
            ("lt", '<'),
            ("gt", '>'),
            ("quot", '"'),
            ("apos", '\''),
        ];
        latin.chain(others).chain(xml).collect()
    });
    NAMES.get(name).copied()
}

/// Whether XML allows the character.
pub(crate) fn is_xml(c: char) -> bool {
    !matches!(c, '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\u{fffe}' | '\u{ffff}')
}

#[cfg(test)]
mod tests {
    use super::resolve;

    #[test]
    fn references() {
        for (name, c) in [
            ("amp", '&'),
            ("nbsp", '\u{a0}'),
            ("deg", '°'),
            ("plusmn", '±'),
            ("yuml", 'ÿ'),
            ("OElig", 'Œ'),
            ("Dagger", '‡'),
            ("dagger", '†'),
            ("diams", '♦'),
            ("#65", 'A'),
            ("#x1F3AC", '🎬'),
            ("#xd800", '\u{fffd}'),
        ] {
            assert_eq!(resolve(name), Some(c), "{name}");
        }
        for name in [
            "",
            "AMP",
            "bogus",
            "#",
            "#x",
            "#xg",
            "#+65",
            "#0",
            "#8",
            "#xffff",
            "#x110000",
            "#99999999999",
            "oe",
        ] {
            assert_eq!(resolve(name), None, "{name}");
        }
    }
}
