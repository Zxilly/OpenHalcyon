# Six-seat platform matchmaking

For a local deployment, use the HTTPS loopback origin and the local server CA.
The harness registers six guests using the local player REST API, confirms a
shared offer, and writes an admission descriptor for the game CLI.

```powershell
python scripts/six_seat_matchmaking.py --origin https://127.0.0.1:8443 --ca local-ca.pem --output match.json
```

The separate stock CE adapter uses the normal guest/session, handle, queue and
accept calls. Use it with designated test identities in the supported exact Elo
group and a stock bootstrap URL for the intended region. The controlled attempt
requires six matching offer IDs and evidence that all six designated identities
occupy the offer. The first acceptance is confirmed against the same offer
before the other five seats accept. While those seats remain pending, normal
`queryPendingMatch` calls record how many of the six roster members the platform
reports as accepted. The receipt and optional descriptor file contain a match descriptor only
when all six observe one assignment with a consistent address.

```powershell
python scripts/ce_exact_group.py --bootstrap $stockBootstrap --mode blitz_pvp_pure --session-file "$env:LOCALAPPDATA/OpenHalcyon-ce-test.dpapi" --receipt public-attempt.json --match-output public-match.json
```

A new receipt path is required for each attempt. With `--session-file`, Windows
DPAPI protects the current test sessions for the current Windows user. A later
attempt reuses the six sessions and checks that all returned to menus first.
When repeating a completed test, use `--require-existing-sessions` to prevent
guest creation if the file is missing and `--exit-post-match` to acknowledge a
completed match before queueing. Seats in any other active state prevent requeue.
Without a session file, process exit drops the temporary session state. The result file
contains no authentication material.

`--measure-sites` is optional and measures TCP connection time only, using just
the endpoint descriptors advertised to each test identity by its own stock
session. The receipt distinguishes connections and failures; no placeholder
latency is submitted for a failed endpoint.
