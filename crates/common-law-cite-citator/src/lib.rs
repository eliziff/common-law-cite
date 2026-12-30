//! Fast, zero-dependency legal citator index and note-up engine for [`common_law_cite`].
//!
//! Streams documents across CPU threads using reusable per-thread [`common_law_cite::Scratch`]
//! arenas and zero-copy [`common_law_cite::ResolvedView`]s, discovers corpus-wide parallel
//! citation equivalences automatically, and writes a compact binary `.cites` index for
//! sub-millisecond `noteup`, `metrics`, `parallels`, `co_cited`, and `top_authorities` queries.

mod build;
mod format;
pub mod ingest;
mod query;

pub use build::{BuildOptions, BuildStats, CitatorBuilder, DocInput};
pub use query::{
    AuthorityMetrics, Citator, CitatorStats, CoCited, NoteUpDoc, NoteUpMention, NoteUpQuery,
    NoteUpResult, PinpointHit, SignalFilter, SortOrder, TopAuthority,
};

use std::fmt;

#[derive(Debug)]
pub enum CitatorError {
    Io(std::io::Error),
    Format(String),
}

impl fmt::Display for CitatorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Format(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for CitatorError {}

impl From<std::io::Error> for CitatorError {
    fn from(err: std::io::Error) -> Self { Self::Io(err) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use common_law_cite::{Authority, PinpointKind, SignalKind};
    use common_law_cite_data as _;

    #[test]
    fn build_noteup_parallels_signals_and_cocited_roundtrip() {
        let docs = vec![
            DocInput {
                id: "case-1".into(),
                citation: Some("2020 ONCA 100".into()),
                title: Some("Alpha v. Beta".into()),
                court: Some("ONCA".into()),
                date: Some("2020-05-12".into()),
                own_citations: vec!["2020 ONCA 100".into()],
                text: "See R. v. Jordan, 2016 SCC 27, [2016] 1 S.C.R. 631 at paras. 46-48 [Jordan]. Also consider Canada (Minister of Citizenship and Immigration) v. Vavilov, 2019 SCC 65, and Smith v. Jones, 2021 ONCA 412, 155 O.R. (3d) 1. Later, Jordan at para. 49. Self cite: 2020 ONCA 100.".into(),
            },
            DocInput {
                id: "case-2".into(),
                citation: Some("2022 BCCA 50".into()),
                title: Some("Gamma v. Delta".into()),
                court: Some("BCCA".into()),
                date: Some("2022-11-01".into()),
                own_citations: vec!["2022 BCCA 50".into()],
                text: "Contra [2016] 1 S.C.R. 631 at para. 46. Distinguishing Vavilov, 2019 SCC 65. Followed 155 O.R. (3d) 1. Under Criminal Code, R.S.C. 1985, c. C-46, s. 718.2.".into(),
            },
        ];

        let tmp = std::env::temp_dir().join("clc_citator_unit_test.cites");
        let (citator, stats) = CitatorBuilder::build_and_open(&tmp, &BuildOptions::default(), docs).expect("build");
        let _ = std::fs::remove_file(&tmp);

        assert_eq!(stats.docs, 2);
        assert_eq!(stats.self_citations_skipped, 1);
        assert!(stats.parallel_groups >= 2, "expected Jordan + ONCA/OR parallel groups, got {stats:?}");

        // Parallel discovery: both built-in alias (Jordan) AND corpus-discovered non-aliased parallel (2021 ONCA 412 <-> 155 O.R. (3d) 1)!
        let pars = citator.parallels("2016 SCC 27");
        assert!(pars.contains(&"4:neutral:2016:scc:27".to_owned()), "pars={pars:?}");
        assert!(pars.contains(&"4:reporter:scr:scr:2016:1:631".to_owned()), "pars={pars:?}");
        let onca_pars = citator.parallels("2021 ONCA 412");
        assert!(onca_pars.contains(&"4:neutral:2021:onca:412".to_owned()), "onca_pars={onca_pars:?}");
        assert!(onca_pars.iter().any(|k| k.contains(":155:1")), "onca_pars={onca_pars:?}");
        let onca_noteup = citator.noteup("2021 ONCA 412", &NoteUpQuery::default());
        assert_eq!(onca_noteup.total_docs, 2, "expected case-2 found via corpus-discovered 155 O.R. (3d) 1 link");
        assert_eq!(citator.doc_own_keys("case-1").as_deref(), Some(&["4:neutral:2020:onca:100".to_owned()][..]));

        let res = citator.noteup("2016 SCC 27", &NoteUpQuery::default());
        assert_eq!(res.total_docs, 2, "expected both cases via parallel link, got {res:?}");
        assert_eq!(res.docs[0].doc_id, "case-2"); // newest first
        assert_eq!(res.docs[1].doc_id, "case-1");

        // Negative signal filter picks up `Contra [2016] 1 S.C.R. 631` in case-2!
        let neg = citator.noteup("2016 SCC 27", &NoteUpQuery { signal: SignalFilter::Negative, ..Default::default() });
        assert_eq!(neg.total_docs, 1);
        assert_eq!(neg.docs[0].doc_id, "case-2");
        assert_eq!(neg.docs[0].mentions[0].signal, SignalKind::Contra);

        // Pinpoint range filter (`47` falls inside `46-48`)!
        let pin = citator.noteup("2016 SCC 27", &NoteUpQuery {
            pinpoint: Some("47".into()),
            pinpoint_kind: Some(PinpointKind::Paragraph),
            ..Default::default()
        });
        assert_eq!(pin.total_docs, 1);
        assert_eq!(pin.docs[0].doc_id, "case-1");

        // Co-cited authorities for Jordan should surface Vavilov (shared across both cases).
        let co = citator.co_cited("2016 SCC 27", Some(Authority::Case), 5);
        assert_eq!(co.first().map(|c| c.key.as_str()), Some("4:neutral:2019:scc:65"));
        assert_eq!(co[0].shared_docs, 2);

        // Metrics include both parallels + negative count + date span.
        let m = citator.metrics("2016 SCC 27", true).expect("metrics");
        assert_eq!(m.citing_docs, 2);
        assert_eq!(m.negative_mentions, 1);
        assert_eq!(m.earliest_date.as_deref(), Some("2020-05-12"));
        assert_eq!(m.latest_date.as_deref(), Some("2022-11-01"));

        // Top statutes includes Criminal Code.
        let top_leg = citator.top_authorities(Some(Authority::Statute), 5);
        assert!(top_leg.iter().any(|t| t.key.contains("c-46")), "top_leg={top_leg:?}");
    }
}
