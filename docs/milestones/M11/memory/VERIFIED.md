# M11 part verified: one part of the cache for all blocks

Numbers are provisional: 4 shared cores.

- AC-640: `the_cache_has_the_memory_it_is_given` of pscale-node; `hits_return_the_bytes_and_capacity_is_never_exceeded`, `shards_split_the_capacity`.
- AC-641: `what_finds_blocks_stays_by_itself`; `a_hot_set_survives_a_one_pass_stream_ten_times_ram`.
- AC-642: `reads_through_partitions_miss_seldom` holds three rows of the last column. All are of the git tag `cache-moves-rejected` (also a patch in the project's files), the test of all shapes there: misses for each read of a filter partition, an index partition and a block below it, in a RAM tier of 256 MiB, 30,000 reads a step, after six steps. *Skewed* has the low keys more often. *Two parts* are a fifth for the partitions and the rest for blocks. Where *memory moves* between them, a step is a minute: after 11 and after 45, when nothing moves any more.

  | Partitions, of the cache | before | two parts | moved, 11 | moved, 45 | now |
  |---|---|---|---|---|---|
  | 2%, evenly | 0.601 | 0.592 | 0.543 | 0.539 | 0.505 |
  | 2%, skewed | 0.300 | 0.287 | 0.240 | 0.240 | 0.205 |
  | 5%, evenly | 0.842 | 0.832 | 0.809 | 0.809 | 0.798 |
  | 5%, skewed | 0.628 | 0.609 | 0.576 | 0.574 | 0.557 |
  | 10%, evenly | 0.931 | 0.921 | 0.920 | 0.920 | 0.911 |
  | 10%, skewed | 0.801 | 0.778 | 0.756 | 0.754 | 0.758 |
  | 20%, evenly | 0.972 | 0.980 | 0.978 | 0.979 | 0.961 |
  | 20%, skewed | 0.912 | 0.885 | 0.876 | 0.877 | 0.887 |
  | 40%, evenly | 0.990 | 1.984 | 1.241 | 0.987 | 0.986 |
  | 40%, skewed | 0.972 | 1.419 | 0.980 | 0.948 | 0.955 |
  | 60%, evenly | 0.997 | 2.322 | 1.821 | 1.003 | 0.994 |
  | 60%, skewed | 0.997 | 1.818 | 1.308 | 0.976 | 0.985 |
  | 80%, evenly | 1.194 | 2.487 | 2.112 | 1.501 | 0.998 |
  | 80%, skewed | 1.028 | 2.075 | 1.588 | 1.101 | 1.004 |
  | 100%, evenly | 1.532 | 2.595 | 2.302 | 1.803 | 1.194 |
  | 100%, skewed | 1.111 | 2.247 | 1.808 | 1.294 | 1.030 |
  | 150%, evenly | 2.002 | 2.728 | 2.531 | 2.212 | 1.762 |
  | 150%, skewed | 1.384 | 2.471 | 2.142 | 1.690 | 1.219 |

  Against two parts that have settled, one is at most 0.010 worse, at 20%, and up to 0.6 better. Partitions straight into the main queue change nothing below 60%, and at 150% it is worse (1.28 for 1.23).
- AC-643: `cargo bench -p pscale-cache --bench cache`, the shipping build before and after, six and three rounds by turns, least of each: a decoded block of 32 KiB from RAM 87 to 93 ns before, 86 to 96 after; undecoded 121 to 125, and 125 to 138; from NVMe 3.50 to 3.89 us, and 3.63 to 3.71. OBSERVED-NOT for the undecoded one, 3% by the least.
