//! Select up to two weighted targets in priority order. Only explicit non-delivery permits fallback.
use gateway_contracts::registry::Target;
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct Capabilities {
    pub text: bool,
    pub streaming: bool,
    pub cancellation: bool,
    pub max_input_bytes: usize,
    pub max_output_tokens: u32,
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Invalid,
    Unsupported,
    RejectedBeforeDispatch,
    NotDelivered,
    Timeout,
    Interrupted,
    Unknown,
}

impl Failure {
    pub fn safe_to_retry(self, sent: usize) -> bool {
        sent == 0 && matches!(self, Self::NotDelivered | Self::RejectedBeforeDispatch)
    }
}

pub type Catalog = BTreeMap<(String, String), Capabilities>;

pub fn plan<'a>(
    targets: &'a [Target],
    catalog: &Catalog,
    streaming: bool,
    size: usize,
    draw: u64,
) -> Result<Vec<&'a Target>, Failure> {
    let mut groups: BTreeMap<u16, Vec<&Target>> = BTreeMap::new();
    for target in targets {
        let Some(c) = catalog.get(&(target.provider.clone(), target.model.clone())) else {
            continue;
        };
        if !c.text
            || c.max_input_bytes < size
            || c.max_output_tokens == 0
            || c.timeout_ms == 0
            || streaming && (!c.streaming || !c.cancellation)
            || target.weight == 0
        {
            continue;
        }
        groups.entry(target.priority).or_default().push(target);
    }
    let mut selected = Vec::new();
    for mut group in groups.into_values() {
        while !group.is_empty() && selected.len() < 2 {
            let sum: u64 = group.iter().map(|t| u64::from(t.weight)).sum();
            let mut ticket = draw % sum;
            let index = group
                .iter()
                .position(|t| {
                    let weight = u64::from(t.weight);
                    if ticket < weight {
                        return true;
                    }
                    ticket -= weight;
                    false
                })
                .expect("ticket falls within positive weights");
            selected.push(group.remove(index));
        }
    }
    if selected.is_empty() {
        return Err(Failure::Unsupported);
    }
    Ok(selected)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn weights_limits_and_retry_categories() {
        let make = |model: &str, weight, priority| Target {
            model: model.into(),
            weight,
            priority,
            provider: "mock".into(),
            rate_id: "r".into(),
        };
        let targets = [
            make("first", 1, 1),
            make("second", 3, 1),
            make("reserve", 100, 2),
        ];
        let mut catalog: Catalog = targets
            .iter()
            .map(|t| {
                (
                    (t.provider.clone(), t.model.clone()),
                    Capabilities {
                        text: true,
                        streaming: true,
                        cancellation: true,
                        max_input_bytes: 50,
                        max_output_tokens: 20,
                        timeout_ms: 100,
                    },
                )
            })
            .collect();
        for (ticket, model) in ["first", "second", "second", "second"].iter().enumerate() {
            let routes = plan(&targets, &catalog, true, 50, ticket as u64).unwrap();
            assert_eq!(&routes[0].model, model);
            assert_eq!(routes.len(), 2);
        }
        assert_eq!(
            plan(&targets, &catalog, false, 51, 0),
            Err(Failure::Unsupported)
        );
        catalog.values_mut().for_each(|v| v.cancellation = false);
        assert!(plan(&targets, &catalog, true, 50, 0).is_err());
        assert!(Failure::NotDelivered.safe_to_retry(0));
        assert!(!Failure::RejectedBeforeDispatch.safe_to_retry(1));
        assert!(!Failure::Timeout.safe_to_retry(0));
    }
}
