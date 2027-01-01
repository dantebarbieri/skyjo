# The network of the Genetic bot

`skyjo-core/src/strategies/genetic_network.f32` holds the one network that Genetic plays with,
online, on one device and in the simulator.

| | |
|---|---|
| Source | `GET /api/genetic/model` of the live server, read on 2027-01-01, saved generation "Gen 3000" |
| Lineage, architecture | `2f02939d`, 3 |
| Trained with | 69,885,000 games |
| File | 5,943 little-endian `f32` weights in genome order, 23,772 bytes |
| SHA-256 | `bd72270602e3e73c15fccd95a4a3faf149f4f55571df606762aa734fbc5d78c9` |

## How it was chosen

The live server had 13 saved generations and its current network. Only 7 of these 14 differ: nothing
better was found after generation 3706, so all later ones are the same network.

`skyjo-calibrate networks` lets each network play the same deals against the same opponents: a table
of 2 to 8 players with bots drawn from the nine rated ones, played once with the network in each
seat. The measure, set before the large runs, is how often it finishes ahead of an opponent (ties
count half) over all table sizes, as in the calibration. ± is one standard error over deals. When
this was measured, about once in 100,000 games Survivor chose a place that was already cleared and
the game could not go on; those deals were left out for every network. That is fixed, and all its
other moves are the same, so a repeat also counts those deals and can differ in the last digit.

All networks, seed 20270101:

| Network | Finishes ahead of an opponent | Games won | Final score | Behind the best |
|---|---:|---:|---:|---:|
| Gen 1 | 9.43 ± 0.07 % | 0.86 ± 0.04 % | 122.46 ± 0.08 | 17.32 ± 0.10 |
| Gen 10 | 9.52 ± 0.07 % | 0.73 ± 0.04 % | 120.42 ± 0.08 | 17.24 ± 0.09 |
| Gen 100 | 10.66 ± 0.07 % | 1.05 ± 0.04 % | 117.89 ± 0.08 | 16.10 ± 0.09 |
| Gen 1000 | 19.89 ± 0.10 % | 3.07 ± 0.07 % | 104.75 ± 0.10 | 6.87 ± 0.08 |
| Gen 2000 | 22.27 ± 0.11 % | 4.07 ± 0.08 % | 102.78 ± 0.11 | 4.48 ± 0.08 |
| Gen 3000 | 26.76 ± 0.12 % | 5.88 ± 0.09 % | 98.19 ± 0.11 | 0.00 ± 0.00 |
| Gen 3706 to 9625 | 26.52 ± 0.11 % | 5.61 ± 0.09 % | 98.32 ± 0.11 | 0.24 ± 0.08 |

29995 deals, 150344 games for each network. 5 deals left out.

| Players | Gen 1 | Gen 10 | Gen 100 | Gen 1000 | Gen 2000 | Gen 3000 | Gen 3706 |
|---|---:|---:|---:|---:|---:|---:|---:|
| 2 | 4.85 ± 0.24 % | 3.69 ± 0.22 % | 5.21 ± 0.26 % | 11.32 ± 0.40 % | 13.00 ± 0.43 % | 16.58 ± 0.48 % | 17.25 ± 0.49 % |
| 3 | 10.77 ± 0.25 % | 10.04 ± 0.24 % | 11.52 ± 0.26 % | 17.80 ± 0.33 % | 21.09 ± 0.36 % | 24.40 ± 0.38 % | 24.72 ± 0.37 % |
| 4 | 11.00 ± 0.19 % | 10.57 ± 0.19 % | 12.34 ± 0.20 % | 21.58 ± 0.27 % | 23.87 ± 0.29 % | 28.12 ± 0.30 % | 28.26 ± 0.30 % |
| 5 | 10.62 ± 0.15 % | 10.81 ± 0.15 % | 12.37 ± 0.16 % | 24.36 ± 0.24 % | 25.00 ± 0.24 % | 29.83 ± 0.25 % | 29.23 ± 0.24 % |
| 6 | 9.92 ± 0.12 % | 10.77 ± 0.13 % | 12.29 ± 0.14 % | 22.94 ± 0.21 % | 24.30 ± 0.21 % | 30.21 ± 0.22 % | 29.00 ± 0.21 % |
| 7 | 9.41 ± 0.10 % | 10.49 ± 0.11 % | 10.47 ± 0.11 % | 20.91 ± 0.16 % | 24.30 ± 0.17 % | 29.66 ± 0.18 % | 28.73 ± 0.17 % |
| 8 | 9.54 ± 0.09 % | 10.31 ± 0.09 % | 10.53 ± 0.09 % | 20.39 ± 0.13 % | 24.37 ± 0.14 % | 28.54 ± 0.15 % | 28.48 ± 0.15 % |

The best two again, on new deals, seed 20270102:

| Network | Finishes ahead of an opponent | Games won | Final score | Behind the best |
|---|---:|---:|---:|---:|
| Gen 3000 | 26.89 ± 0.05 % | 5.90 ± 0.04 % | 98.27 ± 0.04 | 0.00 ± 0.00 |
| Gen 3706 to 9625 | 26.60 ± 0.04 % | 5.70 ± 0.04 % | 98.37 ± 0.04 | 0.29 ± 0.03 |

199988 deals, 999484 games for each network. 12 deals left out.

| Players | Gen 3000 | Gen 3706 |
|---|---:|---:|
| 2 | 16.67 ± 0.19 % | 17.37 ± 0.19 % |
| 3 | 24.84 ± 0.15 % | 25.41 ± 0.14 % |
| 4 | 28.29 ± 0.12 % | 28.25 ± 0.11 % |
| 5 | 29.61 ± 0.10 % | 28.85 ± 0.10 % |
| 6 | 30.36 ± 0.08 % | 28.98 ± 0.08 % |
| 7 | 30.04 ± 0.07 % | 29.02 ± 0.07 % |
| 8 | 28.50 ± 0.06 % | 28.37 ± 0.06 % |

Generation 3000 is ahead by 0.29 ± 0.03 points, and was ahead in the first run too. That is small,
and not the same at every table: with 2 or 3 players, generation 3706 is ahead by about 0.6.

Two-player games, 10,000 deals with both seats for each bot, seed 20270103:

| Two players, against | Gen 3000 | Gen 3706 |
|---|---:|---:|
| Greedy | 0.2 ± 0.0 % | 0.3 ± 0.0 % |
| Random | 99.7 ± 0.0 % | 99.8 ± 0.0 % |
| Gambler | 74.1 ± 0.3 % | 73.0 ± 0.3 % |
| Rusher | 52.3 ± 0.3 % | 49.6 ± 0.3 % |
| Defensive | 0.2 ± 0.0 % | 0.3 ± 0.0 % |
| Clearer | 1.1 ± 0.1 % | 2.1 ± 0.1 % |
| Mimic | 20.1 ± 0.3 % | 28.8 ± 0.3 % |
| Saboteur | 0.8 ± 0.1 % | 0.9 ± 0.1 % |
| Survivor | 0.3 ± 0.0 % | 0.5 ± 0.1 % |
| Statistician | 2.2 ± 0.1 % | 2.1 ± 0.1 % |

The rating that follows from its games is in [`skyjo-ffa.md`](skyjo-ffa.md).

To repeat it: `skyjo-calibrate networks --model <file> --blocks 200000 --seed 20270102 --only "Gen 3000" --only "Gen 3706"`.
