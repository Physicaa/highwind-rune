# Rex Server API 27 compatibility

A disposable Linux Rex `0.1.0-snapshot.2714` server advertised and negotiated
API 27. `server.version` reported commit `165f3ad2b40cf9a11299bd2351530017b275a08b`,
built November 28, 2026 at 7:01 AM PST, with `dirty: false`. At the time,
Rex Rune offered revisions 0 through 27 and validated the selected revision in WELCOME.
See [API 28-31 compatibility](server-api28.md) for the current range.
The existing [API 24 record](server-api24.md) covers snapshot 2670 and earlier
feature gates.

| Revision | Wire change observed on snapshot 2714 | Rex Rune |
| --- | --- | --- |
| 25 | A trusted Program Resume read can include `reported_command` when it differs from the assembled `command` that Rex would run. The assembled command is also returned as `command` to older Program Resume clients. | Discards both argument arrays before creating model records. |
| 26 | `session.create`, `session.new_window`, `session.new_split`, `session.new_layer`, and `session.new_block` take optional `idempotency_key`. | Adds a fresh key to each creation request, or preserves the caller's key. Omits the field below API 26. |
| 27 | A Program Resume record can carry `source: "detected"`; its timestamp is the time of detection. | Labels detected rows and continues to use the server's trust verdict. |

The vendored `help.json` is the 345,874-byte `rex api list --json` response,
identical to `GET /api/help`. Compared structurally with snapshot 2670, the
only changes are the five creation arguments and the Program Resume record
schema and descriptions. There are no new catalog methods or block types.

## Program Resume

An eligible foreground process can be detected under a server trust rule with
`detect = true`. A detected record can be untrusted with `extra_argument`
when its launch has an unlisted argument. The catalog also names
`word_excepted` for subcommands excluded by a rule, and updates the
description of `flags_differ`. Snapshot 2714 can send `extra_argument`
even on a connection pinned to API 24. `program_resume_changed` can use the
reason `detected`; all reasons continue to replace the block's record list
under the same sequence checks. The events observed on the disposable
server omitted both command arrays. Replies and events use the same
metadata decoder, which discards both fields if present.

An absent source retains the report presentation used by earlier servers.
An unknown source is displayed as recorded, without echoing its wire value.
Rex Rune still requires explicit, consistent trust metadata before showing a
record as trusted. It does not launch programs or expose their commands.

## Creation keys

A key is an optional string of at most 128 bytes. An empty string or `null`
disables deduplication. An overlength value or non-string value other than
`null` fails with `bad_request` at API 26 and above. A recent successful
request with the same key, method, and principal returns the original
response, even from a second connection or with different arguments. The
response may describe objects that have already changed. The cache is
bounded, in-memory, and does not survive a restart.

Snapshot 2714 ignores the field when negotiated at API 25 or below. Rex
Rune uses the negotiated revision to omit it for old servers and still
sends each action once. Separate actions get separate random keys; replies
and refreshed views remain authoritative.

## Disposable verification

`scripts/api-compat-private.py` and `examples/api_compat_probe.rs` cover
down-negotiation, the existing data ticket and stop-server gates, and
replay and validation of all five creation keys at the 25/26 boundary.
Use `--max-revision 27` with snapshot 2714 or `--max-revision 24` with
snapshot 2670.

`scripts/program-resume-private.py` exercises the production worker and
stand-in programs. On API 27 it checks a detected event, an `extra_argument`
verdict, and on-demand reads that expose only metadata. Its wire observer
checks that `reported_command` is present from API 25 and `source` from
API 27, without printing either argument array.
