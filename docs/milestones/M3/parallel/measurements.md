# One query on several cores: measurements

The times behind [VERIFIED.md](VERIFIED.md): four shared cores of a cloud session, provisional.

One query over a million rows with 0 and 3 helpers (`ops -- helpers`, milliseconds):

| Query | alone | 3 helpers | times as fast |
|---|---|---|---|
| scan, filter, project | 32.8 | 12.7 | 2.6 |
| one group | 56.6 | 20.4 | 2.8 |
| 1,000 groups | 47 | 24.4 | 1.9 |
| 100,000 groups | 117 | 77 | 1.5 |
| hash join | 135 | 43 | 3.1 |
| sort | 85.1 | 41.0 | 2.1 |

A million rows sorted through `psql`, medians in milliseconds; "main" is the server before sorts had helpers. For the
three where "alone" is above "main", ten more runs in alternating order did not repeat it (`text` 1.06, five values
0.94, `numeric` 1.02), and the sort of one thread is the same code.

| `order by` | main, alone | alone | 3 helpers |
|---|---|---|---|
| `int` | 141 | 130 | 71 |
| `numeric` | 211 | 236 | 91 |
| `numeric desc, int` | 199 | 196 | 90 |
| `text`, eight bytes | 181 | 228 | 98 |
| `text`, all beginning alike | 714 | 632 | 274 |
| `float8` | 100 | 97 | 46 |
| five values, `int` | 261 | 319 | 119 |
| nearly all null, `int` | 268 | 232 | 118 |

A long query among short statements (`mixed`, 2026-12-23; servers on three cores, the client on the fourth). Short is `select_pk`, or `tpcb_like` in the last row; its times are 99th percentiles in µs, the long query is counted in scans a second.

| Short: clients × rate | scans, pscale | scans, Postgres | p99, pscale | p99, Postgres | throughput kept, pscale |
|---|---|---|---|---|---|
| none | 16.6 → 42.7 | 7.6 → 17.1 | | | |
| 8 × all they can | 14.5 → 14.4 | 7.4 → 12.4 | 493 → 490 | 475 → 591 | 1.01 |
| 4 × 1,000/s | 16.6 → 29.9 | 7.6 → 18.1 | 325 → 370 | 340 → 4,042 | 1.00 |
| 4 × 250/s | 17.1 → 31.4 | 7.6 → 18.6 | 497 → 516 | 500 → 2,564 | 1.01 |
| 4 × 100/s, writes | 16.6 → 29.4 | 7.5 → 17.4 | 1,866 → 1,718 | 1,710 → 6,561 | 1.01 |

Each pair is without helpers and with them (two workers for Postgres).

## Beside big sorts

The long query sorts a million rows (`PSCALE_LONG=big_sort scripts/server-vs-pg.sh mixed`, 2026-12-23). Throughput of
short statements with helpers: 1.00, 1.02, 1.03 and 0.99 of that without. Sorts a second: 7.2 → 15.9 on an idle
server, 6.7 → 10.6 beside key lookups (Postgres, which sorts with one thread here: 2.2). The script exits 1: the
99th percentile of lookups is above Postgres's 0.52 ms, without helpers (0.73) as with them (0.88).

45 runs of 1.5 s each in turn, medians in µs:

| Short: 4 clients | median | 99th percentile | 99.9th | sorts/s |
|---|---|---|---|---|
| lookups, 1,000/s each: no helpers | 148 | 483 | 3,487 | 8.2 |
| with helpers | 146 | 610 | 3,676 | 11.2 |
| no helpers, a stranger's loop in the lowest class (another 45 runs: 472 without it) | 143 | 464 | 3,723 | 7.9 |
| writes, 100/s each: no helpers | 1,133 | 2,778 | 8,002 | 8.1 |
| with helpers | 1,133 | 3,086 | 8,065 | 11.1 |

So the slowest hundredth of lookups waits 0.13 ms longer. Main without this change does no better (40 runs in turn:
1,380 there, 1,174 here, in a noisier hour). In traces of the scheduler and of futexes, waits for the
store's lock cover 40 to 90% of the difference: more scans run, and short statements wait for them more often. Taken out: cutting a scan held it for 0.35 ms, and now lets others in after 32 keys. Tried
without effect: scans that look for others every 8 rows instead of 32.

## Join builds

The slots of a right side by one thread, scattered `int8` keys, milliseconds (medians of 13 to 100 runs in turn):

| Rows | as before | in steps |
|---|---|---|
| 65,536 | 0.82 | 1.02 |
| 131,072 | 1.95 | 1.80 |
| 200,000 | 3.97 | 2.78 |
| 1,000,000 | 33.7 | 20.9 |
| 3,000,000 | 129 | 66 |

Joins of a table of a million rows with itself through `psql`, medians of twelve in milliseconds; "main" is the server before.
"Alone" is with helpers off, where the code is the same and differences are noise:

| Join on | main, alone | alone | main, 3 helpers | 3 helpers |
|---|---|---|---|---|
| `int` key | 256 | 254 | 123 | 110 |
| another `int` with the key | 300 | 301 | 128 | 121 |
| `text`, all beginning alike | 405 | 415 | 192 | 150 |
| `int` key, 100,000 rows on the right | 114 | 122 | 55 | 57 |

Beside short statements on three cores (`PSCALE_LONG=big_join`, 57 runs of 1.5 s each in turn, all with helpers):
throughput and median time of the short ones as on main, 99th percentile of lookups 809 µs (main 838) and of writes
3.8 ms (3.9; over 152 other runs 3.8 and 3.7). Joins a second: 6.05 ± 0.04 there, main 6.25 ± 0.04, and 6.12 if nobody
helps with the build. So a busy node gains nothing from it, and may lose 2 to 4% of the long join.
