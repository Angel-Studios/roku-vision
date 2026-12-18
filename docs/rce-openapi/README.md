# RCE OpenAPI summaries

This folder holds a summary of each public RCE OpenAPI file for risk R3 of
[docs/architecture.md](../architecture.md). Each summary records the API version, the SHA-256 of the
normalized file, the paths with their HTTP methods, and the schema names with their field
names. A weekly workflow compares the live files with these summaries to detect API changes.

| Summary | URL | Version | Summary date |
|---|---|---|---|
| [core-api.summary.json](core-api.summary.json) | `https://docs.rce.roku.com/core-api/openapi.json` | 6.0.0 | 2026-12-17 |
| [instance-api.summary.json](instance-api.summary.json) | `https://docs.rce.roku.com/instance-api/openapi.json` | 1.3.1 | 2026-12-17 |

The summaries hold only names from the public files, and the full files stay at Roku.

To update the stored summaries, run `scripts/rce-openapi-check.sh --update`. Examine the
diff. Update the version and the summary date in the table above. Record each change that
affects `rce-client`.
