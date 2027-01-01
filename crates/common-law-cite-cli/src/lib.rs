//! Shared gold-packet loading and resolution scoring utilities.

#[cfg(test)]
use common_law_cite_data as _;

pub mod gold_packets {
    pub mod corpus;
    pub mod lines;
    pub mod score;
    pub mod types;
    pub mod v3;
}
