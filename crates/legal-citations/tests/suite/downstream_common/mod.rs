//! Hand-built citations and a small registry for the downstream stage tests
//! (parallel, resolve, key, format, url), independent of find/classify.
#![allow(dead_code)]

use legal_citations::registry::Registry;
use legal_citations::{
    Authority, Citation, CourtRef, Fields, Form, Format, Parties, Pinpoint, PinpointKind, Span,
};

pub fn span(text: &str, start: usize) -> Span {
    Span {
        start,
        end: start + text.len(),
        text: text.to_owned(),
    }
}

/// Offset of the `occurrence`th (0-based) `needle` in `text`.
pub fn at(text: &str, needle: &str, occurrence: usize) -> usize {
    text.match_indices(needle)
        .nth(occurrence)
        .unwrap_or_else(|| panic!("{needle:?} #{occurrence} not in {text:?}"))
        .0
}

pub struct B(pub Citation);

pub fn cite(index: usize, form: Form, authority: Authority, core: &str, start: usize) -> B {
    B(Citation {
        index,
        form,
        authority,
        format: None,
        span: span(core, start),
        signal: None,
        full_span: span(core, start),
        style: None,
        parties: None,
        fields: Fields::default(),
        court: None,
        jurisdiction: None,
        language: None,
        pinpoints: Vec::new(),
        parentheticals: Vec::new(),
        history: Vec::new(),
        short_name: None,
        explicit_short_name: None,
        parallel_group: None,
        alias: None,
        interpretations: Vec::new(),
        antecedent: None,
        key: None,
        relaxed: false,
        reasons: Vec::new(),
    })
}

pub fn case(index: usize, core: &str, start: usize) -> B {
    cite(index, Form::Full, Authority::Case, core, start)
}

impl B {
    pub fn format(mut self, format: Format) -> Self {
        self.0.format = Some(format);
        self
    }
    pub fn authority(mut self, authority: Authority) -> Self {
        self.0.authority = authority;
        self
    }
    pub fn fields(mut self, edit: impl FnOnce(&mut Fields)) -> Self {
        edit(&mut self.0.fields);
        self
    }
    pub fn neutral(self, year: &str, series: &str, number: &str) -> Self {
        self.format(Format::Neutral).fields(|fields| {
            fields.year = Some(year.into());
            fields.series = Some(series.into());
            fields.number = Some(number.into());
        })
    }
    pub fn reporter(self, year: Option<&str>, volume: Option<&str>, reporter: &str, page: &str) -> Self {
        self.format(Format::Reporter).fields(|fields| {
            fields.year = year.map(Into::into);
            fields.volume = volume.map(Into::into);
            fields.reporter = Some(reporter.into());
            fields.page = Some(page.into());
        })
    }
    pub fn court(mut self, id: &str) -> Self {
        self.0.court = Some(CourtRef {
            id: id.into(),
            text: id.to_uppercase(),
        });
        self
    }
    pub fn jurisdiction(mut self, id: &str) -> Self {
        self.0.jurisdiction = Some(id.into());
        self
    }
    /// A style of cause immediately in front of the core, separated by `, `.
    pub fn style(mut self, style: &str) -> Self {
        let start = self.0.span.start.saturating_sub(style.len() + 2);
        self.0.style = Some(span(style, start));
        self.0.full_span = Span {
            start,
            end: self.0.full_span.end,
            text: format!("{style}, {}", self.0.full_span.text),
        };
        self.0.short_name = Some(style.into());
        self
    }
    pub fn parties(mut self, plaintiff: &str, defendant: &str) -> Self {
        self.0.parties = Some(Parties {
            plaintiff: Some(plaintiff.into()),
            defendant: Some(defendant.into()),
        });
        self
    }
    pub fn short(mut self, name: &str) -> Self {
        self.0.short_name = Some(name.into());
        self
    }
    pub fn explicit(mut self, name: &str) -> Self {
        self.0.explicit_short_name = Some(name.into());
        self
    }
    pub fn note(self, note: u32) -> Self {
        self.fields(|fields| fields.note = Some(note))
    }
    pub fn pin(mut self, kind: PinpointKind, first: &str, last: Option<&str>) -> Self {
        self.0.pinpoints.push(Pinpoint {
            kind,
            span: span(first, 0),
            first: first.into(),
            last: last.map(Into::into),
        });
        self
    }
    /// Extend the full span to `end` (pinpoints, parentheticals).
    pub fn full_to(mut self, text: &str, end: usize) -> Self {
        self.0.full_span = span(&text[self.0.full_span.start..end], self.0.full_span.start);
        self
    }
    pub fn language(mut self, language: &str) -> Self {
        self.0.language = Some(language.into());
        self
    }
    pub fn build(self) -> Citation {
        self.0
    }
}

pub fn ibid(index: usize, start: usize) -> Citation {
    cite(index, Form::Ibid, Authority::Unknown, "Ibid", start).build()
}

pub fn supra(index: usize, name: Option<&str>, note: Option<u32>, start: usize) -> Citation {
    let text = match note {
        Some(note) => format!("supra note {note}"),
        None => "supra".to_owned(),
    };
    let mut citation = cite(index, Form::Supra, Authority::Unknown, &text, start).build();
    citation.fields.note = note;
    citation.short_name = name.map(Into::into);
    citation
}

/// The registry consumers read.
pub fn registry() -> &'static Registry {
    legal_citations::registry::registry()
}
