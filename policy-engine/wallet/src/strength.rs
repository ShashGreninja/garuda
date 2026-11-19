//! How strong a new policy password is, shown as the user types it (`NewPassword`). The
//! checklist is shown before typing starts; Enter is refused below `Strength::Fair`. The
//! engine's own floor (`engine_proto::MIN_POLICY_PASSWORD`) is checked as well.

/// Passwords people pick first; any of them, in any case, is Weak.
const COMMON: &[&str] = &[
    "password",
    "password1",
    "passw0rd",
    "12345678",
    "123456789",
    "1234567890",
    "qwerty123",
    "qwertyuiop",
    "iloveyou",
    "letmein1",
    "admin123",
    "welcome1",
    "11111111",
    "00000000",
    "abc12345",
    "ethereum",
    "bitcoin1",
    "wallet123",
];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Strength {
    Weak,
    Fair,
    Good,
    Strong,
}

impl Strength {
    pub fn label(self) -> &'static str {
        match self {
            Strength::Weak => "Weak",
            Strength::Fair => "Fair",
            Strength::Good => "Good",
            Strength::Strong => "Strong",
        }
    }
}

/// One rule and whether the password meets it.
pub struct Rule {
    pub text: &'static str,
    pub met: bool,
}

pub fn rules(p: &str) -> Vec<Rule> {
    let n = p.chars().count();
    vec![
        Rule {
            text: "At least 4 characters (12 or more is better)",
            met: n >= engine_proto::MIN_POLICY_PASSWORD,
        },
        Rule {
            text: "Upper and lower case letters",
            met: p.chars().any(char::is_uppercase) && p.chars().any(char::is_lowercase),
        },
        Rule {
            text: "A number",
            met: p.chars().any(|c| c.is_ascii_digit()),
        },
        Rule {
            text: "A symbol, such as ! ? # or a space",
            met: p.chars().any(|c| !c.is_alphanumeric()),
        },
        Rule {
            text: "Not a common password",
            met: !p.is_empty() && !COMMON.contains(&p.to_lowercase().as_str()),
        },
    ]
}

/// One point per rule met (the common-password rule only counts against), one more for 12
/// characters or longer.
pub fn strength(p: &str) -> Strength {
    let rules = rules(p);
    if !rules[4].met || p.chars().count() < engine_proto::MIN_POLICY_PASSWORD {
        return Strength::Weak;
    }
    let score = rules[..4].iter().filter(|r| r.met).count() + usize::from(p.chars().count() >= 12);
    match score {
        0 | 1 => Strength::Weak,
        2 => Strength::Fair,
        3 | 4 => Strength::Good,
        _ => Strength::Strong,
    }
}

/// The meter: `████░░░░ Good`, a quarter of the bar per level.
pub fn meter(s: Strength) -> String {
    let filled = (s as usize + 1) * 2;
    format!(
        "{}{} {}",
        "█".repeat(filled),
        "░".repeat(8 - filled),
        s.label()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strength_follows_the_rules() {
        assert_eq!(strength(""), Strength::Weak);
        assert_eq!(strength("abc"), Strength::Weak, "under the engine's floor");
        assert_eq!(strength("password1"), Strength::Weak, "common");
        assert_eq!(strength("PassWord1"), Strength::Weak, "common in any case");
        assert_eq!(strength("abcdefgh"), Strength::Weak);
        assert_eq!(strength("abcdefg1"), Strength::Fair);
        assert_eq!(strength("Abcdefg1"), Strength::Good);
        assert_eq!(strength("Abcdefg1!"), Strength::Good);
        assert_eq!(strength("Abcdefgh123!"), Strength::Strong);
        assert_eq!(meter(Strength::Fair), "████░░░░ Fair");
        let met: Vec<bool> = rules("Ab1!").iter().map(|r| r.met).collect();
        assert_eq!(met, [true, true, true, true, true]);
        assert!(
            !rules("Ab1").first().unwrap().met,
            "under the engine's floor"
        );
    }
}
