# Expansion Status & Deferred Jurisdictions

The 7 jurisdictions originally staged here (`sct`, `nir`, `lk`, `tz`, `mw`, `vu`, `bd`) have been promoted into [`../manifests/`](../manifests/) and [`../gold/version3/`](../gold/version3/) (67–72 annotated docs each; 5 Malawi `CC-BY-NC*` OpenAlex articles were removed from the public corpus).

The JSONL files in this directory are kept as the historical candidate pools of 128 URLs each (for example, unused public-domain candidates remain available for future expansion or backfilling).

## Deferred or Excluded Candidates

- **Live access / bot-gate / infrastructure blocks:** Pakistan (`supremecourt.gov.pk` 403, `data.lhc.gov.pk` timeout, `caselaw.shc.gov.pk` login-walled), Namibia (`judiciary.na` Cloudflare), Sri Lanka Court of Appeal (`courtofappeal.lk` Cloudflare), Zimbabwe (`jsc.org.zw` broken TLS chain), Turks & Caicos (`tcilii.org` 403), Tonga (`ago.gov.to` disconnect / `legislation.gov.to` DNS), Israel (`supreme.court.gov.il` English search requires SharePoint JS), Rwanda (`amategeko.gov.rw` SPA & predominantly Kinyarwanda), Mauritius (MauPass login on archives).
- **License / statutory basis exclusions:** Ghana, Zambia, Fiji, and Brunei lack upfront blanket statutory public-domain exclusions for judgments; PNG, Samoa, Solomon Islands, and Botswana judgments are primarily bulk-hosted on PacLII/LII portals with scraping/redistribution restrictions; Jersey (`jerseylaw.je` judgments) and Barbados (`barbadoslawcourts.gov.bb`) assert All Rights Reserved.
