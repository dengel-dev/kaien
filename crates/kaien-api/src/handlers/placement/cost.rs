//! All inputs use a single currency and integer minor units per month.
//! A blank estimate is different from spare capacity explicitly priced at zero.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Currency {
    Eur,
    Usd,
    Gbp,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub id: String,
    pub region: String,
    pub base: Option<u64>,
    pub extra: Option<u64>,
    pub traffic: Option<u64>,
}

#[derive(Default, Debug, PartialEq, Serialize)]
pub(super) struct Cost {
    pub added: Option<u64>,
    pub total: Option<u64>,
}

impl Offer {
    pub fn cost(&self) -> Result<Cost, &'static str> {
        // Keep the entire sum exactly representable in the browser.
        for value in [self.base, self.extra, self.traffic].into_iter().flatten() {
            if value > 1_000_000_000_000 {
                return Err("Monthly amounts must be at most 10 billion in the selected currency");
            }
        }
        let added = self.extra.zip(self.traffic).map(|(a, b)| a + b);
        Ok(Cost {
            added,
            total: self.base.zip(added).map(|(a, b)| a + b),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn quote(base: u64, extra: u64, traffic: u64) -> Offer {
        Offer {
            id: "local".into(),
            region: "DE".into(),
            base: Some(base),
            extra: Some(extra),
            traffic: Some(traffic),
        }
    }

    #[test]
    fn ranking_uses_new_cost_including_overage() {
        let cheap_vm = quote(400, 0, 301).cost().unwrap();
        let spare = quote(2400, 25, 30).cost().unwrap();
        assert_eq!(spare.total, Some(2455));
        assert!(spare.added < cheap_vm.added);
        assert_eq!(quote(0, 55, 0).cost().unwrap().added, spare.added);
    }

    #[test]
    fn missing_estimates_are_never_silent_zeros() {
        let mut offer = quote(900, 0, 0);
        assert_eq!(offer.cost().unwrap().added, Some(0));
        offer.base = None;
        assert_eq!(
            offer.cost().unwrap(),
            Cost {
                added: Some(0),
                total: None
            }
        );
        offer.traffic = None;
        assert_eq!(offer.cost().unwrap(), Cost::default());
        offer.extra = Some(u64::MAX);
        assert!(offer.cost().is_err());
    }

    #[test]
    fn one_currency_for_the_whole_review() {
        assert!(serde_json::from_str::<Currency>("\"XYZ\"").is_err());
        assert!(
            serde_json::from_str::<Offer>(r#"{"id":"local","region":"eu","currency":"USD"}"#)
                .is_err()
        );
    }
}
