# `skyjo:ffa` bot calibration

Rules version 2, engine build `34f3e51db2c76921ac76ad808ee046e4e0bb3cb9`, skillratings-0.29.3/adapter-1 (Weng-Lin BT-full, display = 1500 + 40(μ − 25)). 50000 fitting games over seeds [1592590337, 1592590338, 1592590339, 1592590340, 1592590341]; 2000 held-out games (seed 1592590576).

| Strategy | μ | Display | SE (display) | 95 % interval (display) | Fixed σ | Seed spread (display) | Win rate |
|---|---:|---:|---:|---|---:|---:|---:|
| Statistician | 28.172 | 1627 | 1.4 | 1624 – 1630 | 0.500 | 18.3 | 41.0 % |
| Saboteur | 25.712 | 1528 | 1.4 | 1526 – 1531 | 0.500 | 11.0 | 28.1 % |
| Mimic | 25.383 | 1515 | 1.4 | 1513 – 1518 | 0.500 | 17.9 | 23.9 % |
| Survivor | 25.086 | 1503 | 1.4 | 1501 – 1506 | 0.500 | 17.0 | 25.0 % |
| Defensive | 25.039 | 1502 | 1.4 | 1499 – 1504 | 0.500 | 11.1 | 24.4 % |
| Greedy (anchor) | 25.000 | 1500 | 0.0 | 1500 – 1500 | 0.500 | 0.0 | 24.6 % |
| Clearer | 22.560 | 1402 | 1.4 | 1400 – 1405 | 0.500 | 11.5 | 16.6 % |
| Genetic | 17.023 | 1181 | 1.2 | 1179 – 1183 | 0.500 | 10.8 | 5.3 % |
| Rusher | 15.074 | 1103 | 1.6 | 1100 – 1106 | 0.500 | 20.8 | 9.5 % |
| Gambler | 14.264 | 1071 | 1.6 | 1067 – 1074 | 0.500 | 12.4 | 5.7 % |
| Random (excluded, < 1 % wins) | – | – | – | – | – | – | 0.8 % |

## Acceptance

| Held-out cell | Games | Observed | Predicted | Pass |
|---|---:|---:|---:|---|
| Greedy | 762 | 0.6121 | 0.6028 | yes |
| Gambler | 786 | 0.1838 | 0.2017 | yes |
| Rusher | 787 | 0.2266 | 0.2287 | yes |
| Defensive | 796 | 0.6076 | 0.6055 | yes |
| Clearer | 792 | 0.5023 | 0.5069 | yes |
| Mimic | 788 | 0.6137 | 0.6138 | yes |
| Saboteur | 801 | 0.6444 | 0.6321 | yes |
| Survivor | 826 | 0.6155 | 0.6064 | yes |
| Statistician | 773 | 0.7241 | 0.7228 | yes |
| Genetic | 785 | 0.2819 | 0.2911 | yes |

- Held-out log-loss 0.55466 vs. all-equal 0.69315.
- Live-path probe (Statistician, 400 games): final 1653.5 vs. fitted 1626.9, RD 31.1 (limit 2 × RD = 62.2).
- Synthetic recovery: worst |fitted − truth| = 2.04 SE (limit 3).
- Golden 500-game run: `78ffd679cf277d5263644e37dd9c53fbf9dc61f68446194e1177b1228445c1ba` (repeat identical).

## Notes

- `Genetic` was added later (`skyjo-calibrate add`): fitted against the other bots' ratings, which stayed exactly as they were. The acceptance tests were run again with it in the pool. Its network: `calibration/genetic.md`.
- SE is the composite-likelihood standard error, which ignores the correlation between pairs in one game, so it is optimistic; the seed spread is the honest variability. Fixed σ is floored at 0.5 (20 display points).
- Regenerate with `cargo run --release -p skyjo-calibrate -- run --engine-build <sha>`, then `skyjo-calibrate add --bot Genetic`; re-bind to a deployed build with `skyjo-calibrate restamp`.
