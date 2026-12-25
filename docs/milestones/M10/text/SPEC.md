# M10 part: text in SQL

Part of [M10](../SPEC.md); owns AC-100..119. Design: [search](../../../design/search.md) §1, §3 and §4; decision OQ-93. Postgres's full-text search as it is, an index for it, and an index that ranks by BM25.

## Serves

FR-Q9, FR-I3 (its `tsvector` part), FR-I6, FR-I7, NFR-C4, NFR-L7, NFR-E1, OQ-63, OQ-64, OQ-78, OQ-82, OQ-93.

## Delta

- **`pscale-text`,** a new crate without I/O: Postgres's default parser (its 23 kinds of token), the dictionaries `simple` and the 28 of Snowball with Postgres's stop words, and its 29 configurations. The
  stemmers are written by Snowball's own compiler from the version Postgres 17 uses (v2.2.0), over a small runtime of ours that changes a word in place.
- **The types** `tsvector`, `tsquery`, `regconfig` and `regdictionary` with Postgres's OIDs, limits, text and binary formats, comparisons and casts, and arrays of them.
- **The functions** of Postgres's chapter 9.13 but for those under *Not here*: `to_tsvector` (of `text`, `json`, `jsonb`), `to_tsquery`, `plainto_tsquery`, `phraseto_tsquery`, `websearch_to_tsquery`, `ts_rank`, `ts_rank_cd`, `ts_headline`, `ts_lexize`, `ts_parse`,
  `ts_token_type`, `ts_debug`, `ts_rewrite`, `setweight`, `strip`, `length`, `ts_delete`, `ts_filter`, `unnest`, `array_to_tsvector`, `tsvector_to_array`, `numnode`, `querytree`, `tsquery_phrase`, `get_current_ts_config`; the operators `@@`, `@@@`, `||`, `&&`, `!!`, `<->`, `@>`, `<@`.
- **`default_text_search_config`** can be set and shown; it is `pg_catalog.english` in a new database. What takes no configuration depends on it, so it is stable and no index is over it, as in Postgres.
- **Different from Postgres:** no key and no B-tree index over a `tsvector` or `tsquery` (`0A000`: only their order would come of it, which nobody searches by); no `NOTICE` that a query has no words left or that a word is too long to be indexed, since a function has no way to send one; `default_text_search_config` takes no name with a database before the schema, not even its own; and like every setting it is read once for a statement, so `set_config` counts from the next one on.
- **`USING gin`** over a `tsvector` column, or over `to_tsvector('config', column)`: an entry of the bucket's set like a vector index (OQ-82), which names the way to the text or the vector in a row and the configuration. The index holds which row has which lexemes, not where: a phrase
  or a weight is decided in the row, which is read anyway, as after Postgres's GIN. A condition `x @@ q` over the same column or
  the same call asks it for the rows that can match, and the statement checks each, unless the lexemes alone decide: words, prefixes, `&`, `|` and `!`, but no phrase or weight. Several with `AND` over one index are one search; `OR` asks for each side and takes all rows of both. A query that a row without any of its lexemes matches scans, and so does one over a `tsvector` column that finds more than a third of the rows,
  and any that finds more than 200,000. Up to 1,024 rows that a B-tree finds are read by that instead.
- **Different from Postgres's GIN:** a text whose `tsvector` would be over 1 MiB is not refused by `INSERT`, which does not wait for the index; every search by the index then meets the row and fails with `54000`, as a scan does. The key is a `tsvector` column or that one call over `text`, `varchar`, `char(n)`, `json` or `jsonb`: others, several columns, `INCLUDE` and `WHERE` are `0A000`.
  A join does not look up the other side's query in an index: it scans. A join that finds the table's rows by their keys still does.
- **`USING bm25 (column) WITH (text_config = ...)`** and `column <@> 'words'`, `to_bm25query`: pg_textsearch's syntax and sign (less is better). `ORDER BY column <@> q LIMIT k` goes by the node `Nearest`. Phrases in double quotes, which pg_textsearch lacks. Without the index the statement scans, with the statistics of the whole table.
  `k1` and `b` are the index's; with others than 1.2 and 0.75 a search looks at every match. The words may be those of another row: a `LATERAL` query that ranks by them finds the best texts for each row by the index. Without one each different words read all texts again. Up to 20,000 rows come from the index, more from a sort; so do phrases of over 32 words together, over 1,024 words, and words that the texts have more than 12 million times together (8 million if they are over 32), since a search in the index cannot be stopped. After the rows that have a word come the others, as from a sort. `RETURNING` ranks what was written by the texts from before the statement; no `CHECK`, `DEFAULT`, `USING` of `ALTER TABLE` or `WHERE` of `COPY` ranks (`0A000`). `EXPLAIN` does not show the reading of all texts that takes place of the counts where an index does not serve. With `FOR UPDATE` and its kin all rows are sorted: a row that is passed over needs the next best, and the search has only so many.
- **Different from pg_textsearch:** texts without a word do not count as texts; an index of another column does not rank this one; no warning where a column has two; the index is named by a constant. Not here: several columns, `text[]`, expressions and partial indexes, a `WHERE` with `@@` inside the ranked search, `bm25_force_merge` and its other functions (`0A000` or `42883`).
- **Exactly what the snapshot sees,** as for vectors: own writes laid over, SIREAD locks that only rows a `gin` search would find meet, and all rows for `bm25`, a scan when the index does not serve.
- Not here: `CREATE TEXT SEARCH CONFIGURATION | DICTIONARY | PARSER | TEMPLATE` and what they need from a server's files (`ispell`, `synonym`, `thesaurus`): `0A000`; `USING gist`; `gin` over arrays, `jsonb` and trigrams (FR-I3's other parts); `tsvector_update_trigger`, `ts_stat` and `ts_rewrite(tsquery, text)`, which need triggers and queries inside functions (`0A000`);
  generated columns and indexes on any other expression; aggregates and sorting over a search (AC-120 on).

## Acceptance criteria

- AC-100: the parser gives the tokens and kinds of Postgres 17's for recorded texts: each kind, broken ones, every script, and 10,000 random ones made of the bytes its states tell apart.
- AC-101: each stemmer gives Postgres's lexeme for recorded words that reach each branch a search could reach, and by hand for every word of Snowball's own vocabulary for its language (not all of it may be in this repository); and each configuration Postgres's for recorded texts, stop words among them.
- AC-102: input, output in both formats, limits, comparisons, casts, functions and operators of the types give what Postgres 17 gives, value or SQLSTATE and message, for recorded answers over valid, invalid, edge and random inputs.
- AC-103: `tstypes.sql` and `tsearch.sql` match through the server but for statements that need something from *Not here* or another milestone, each refused or listed with its reason. Each statement of `tsdicts.sql` needs `CREATE TEXT SEARCH`, so it is not run.
- AC-104: `CREATE INDEX ... USING gin | bm25`, `DROP INDEX` and their failures answer as Postgres's do, or `0A000`; what committed is built, followed, handed on and dropped as AC-84 has it for vectors.
- AC-105: over random transactions with own writes, savepoints, folds, restarts and all isolation levels, `@@` by the index gives the rows that a scan of the same transaction gives.
- AC-106: so does `<@>`: the same rows, each with the score that BM25 with the statistics of the snapshot's rows gives it, once no dead rows are in the segments.
- AC-107: under SERIALIZABLE, write skew through either index is refused as through a scan, and two transactions over terms that differ do not disturb each other through `gin`.
- AC-108: whatever keeps an index from serving gives the scan's rows, and a statement that is to end does so within 100 ms, with up to a million rows in the index.
- AC-109: `to_tsvector('english', ...)` takes at most half of Postgres's CPU over English and mixed text, and no allocation per token; `@@` and `ts_rank` at most Postgres's.
- AC-110: over 200,000 rows, warm, through the server: a `gin` search for one term, two terms and a phrase takes at most the CPU of Postgres 17 with its GIN; the goal is half. `ORDER BY ... <@> ... LIMIT 10` takes at most a tenth of Postgres's `ts_rank` sort.
- AC-111: an idle index makes no request; a commit to an indexed table stays within AC-60 and AC-61.
- AC-112: at least 95% of lines of the new crate; every fault planted by mutation is caught or explained in `VERIFIED.md`.

## Test plan

| AC | Test first | Wrong behaviour it catches |
|---|---|---|
| 100, 101 | tokens and lexemes recorded from Postgres 17.12; Snowball's vocabularies | a state of the parser that is only nearly Postgres's |
| 102, 103 | the function oracle, the regression runner | an edge of a type nobody thought of |
| 104, 108 | the DDL and gateway oracles, nodes lost at each step | an index nobody builds |
| 105 to 107 | random transactions against the plan with the index off | a row missed, or not visible |
| 109, 110 | benches beside Postgres on the same machine | a correct search that is slow |

## Request budget

| Operation | PUT | GET | Rounds |
|---|---|---|---|
| `CREATE INDEX`, `DROP INDEX`, building, folds, a handover | as for [vectors](../vectors/SPEC.md) | | |
| A search, cold | 0 | the index's heads, dictionary blocks and postings, then the rows | 3 and the rows' |
| A search, warm; an idle index | 0 | 0 | 0 |

## Performance budget

Hot: the parser and stemmers (AC-109), which run for each row written and, without an index, read; `@@` on a stored `tsvector`, read without a copy; a search and its rows (AC-110).

## Risks

- The parser is a machine of 70-odd states with special cases for URLs and hyphens: it is ported state by state, and random texts are compared, not only good ones.
- The reference database has the `C` locale, where Postgres's parser takes every character past ASCII for a letter. pscale has that one collation (OQ-66), so it does so too, and the difference from a database in another locale is documented.
- Three other tracks change the binder and the planner: what is new there comes last, in small steps agreed with them.

## Tasks

- M10.30: this spec, OQ-93, `pscale-text` (AC-100, AC-101, its half of AC-109).
- M10.31: the types and functions (AC-102, AC-103). M10.32: `ts_headline`, `ts_rewrite`, the rest of chapter 9.13.
- M10.33: `USING gin` (AC-104, AC-105, AC-107, AC-108). M10.34: `bm25` and `<@>` (AC-106).
- M10.35: speed, mutants, `VERIFIED.md` (AC-109 to AC-112).
