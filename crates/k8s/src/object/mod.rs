//! `k8s object diff`: two objects of any kind the API server serves, CRDs
//! included, for what no curated diff covers; `k8s kubectl run` reads them.

pub(crate) mod diff;
