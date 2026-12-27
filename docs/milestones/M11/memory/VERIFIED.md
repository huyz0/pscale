# M11 part verified: one part of the cache for all blocks

Numbers are provisional: 4 shared cores.

- AC-640: `the_cache_has_the_memory_it_is_given` of pscale-node; `hits_return_the_bytes_and_capacity_is_never_exceeded`, `shards_split_the_capacity`.
- AC-641: `what_finds_blocks_stays_by_itself`; `a_hot_set_survives_a_one_pass_stream_ten_times_ram`.
- AC-642: `reads_through_partitions_miss_seldom` holds three of these. Misses for each read of a filter partition, an index partition and a block, in a RAM tier of 256 MiB, once they no longer change (30,000 reads a step). *Skewed* has the low keys more often. *Two parts* begin with a fifth for the partitions; *that move* is after eleven looks, which would be eleven minutes, and still on its way from 40% on:

  | Partitions, of the cache | before | two parts | that move | now |
  |---|---|---|---|---|
  | 5%, evenly read | 0.84 | 0.83 | 0.81 | 0.80 |
  | 5%, skewed | 0.63 | 0.61 | 0.58 | 0.57 |
  | 10%, skewed | 0.81 | 0.78 | 0.76 | 0.77 |
  | 20%, skewed | 0.91 | 0.88 | 0.88 | 0.89 |
  | 40%, skewed | 0.97 | 1.42 | 0.96 | 0.96 |
  | 60%, skewed | 0.99 | 1.82 | 1.18 | 0.99 |
  | 80%, skewed | 1.03 | 2.07 | 1.45 | 1.01 |
  | 100%, evenly | 1.54 | 2.60 | 2.20 | 1.20 |
  | 150%, skewed | 1.38 | 2.47 | 2.04 | 1.23 |

  With 2%, skewed, 0.31 before and 0.21 now. To put partitions into the main queue at once, whether they were read before or not, changes nothing below 60%, and at 150% it is worse (1.28 for 1.23).
- AC-643: NOT-RUN: the machine is building something else; before the PR.
