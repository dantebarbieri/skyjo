# `skyjo:ffa` bot calibration

Rules version 2, engine build `34f3e51db2c76921ac76ad808ee046e4e0bb3cb9`, skillratings-0.29.3/adapter-1 (Weng-Lin BT-full, display = 1500 + 40(μ − 25)). 50000 fitting games over seeds [1592590337, 1592590338, 1592590339, 1592590340, 1592590341] after 1 pass(es); 2000 held-out games (seed 1592590576).

| Strategy | μ | Display | SE (display) | 95 % interval (display) | Fixed σ | Seed spread (display) | Win rate |
|---|---:|---:|---:|---|---:|---:|---:|
| Statistician | 28.172 | 1627 | 1.4 | 1624 – 1630 | 0.500 | 18.3 | 41.0 % |
| Saboteur | 25.712 | 1528 | 1.4 | 1526 – 1531 | 0.500 | 11.0 | 28.1 % |
| Mimic | 25.383 | 1515 | 1.4 | 1513 – 1518 | 0.500 | 17.9 | 23.9 % |
| Survivor | 25.086 | 1503 | 1.4 | 1501 – 1506 | 0.500 | 17.0 | 25.0 % |
| Defensive | 25.039 | 1502 | 1.4 | 1499 – 1504 | 0.500 | 11.1 | 24.4 % |
| Greedy (anchor) | 25.000 | 1500 | 0.0 | 1500 – 1500 | 0.500 | 0.0 | 24.6 % |
| Clearer | 22.560 | 1402 | 1.4 | 1400 – 1405 | 0.500 | 11.5 | 16.6 % |
| Rusher | 15.074 | 1103 | 1.6 | 1100 – 1106 | 0.500 | 20.8 | 9.5 % |
| Gambler | 14.264 | 1071 | 1.6 | 1067 – 1074 | 0.500 | 12.4 | 5.7 % |
| Random (excluded, < 1 % wins) | – | – | – | – | – | – | 0.8 % |

## Acceptance

| Held-out cell | Games | Observed | Predicted | Pass |
|---|---:|---:|---:|---|
| Greedy | 908 | 0.5735 | 0.5824 | yes |
| Gambler | 848 | 0.1726 | 0.1783 | yes |
| Rusher | 898 | 0.2023 | 0.2002 | yes |
| Defensive | 832 | 0.6055 | 0.5850 | yes |
| Clearer | 851 | 0.4677 | 0.4773 | yes |
| Mimic | 851 | 0.5858 | 0.5992 | yes |
| Saboteur | 858 | 0.6121 | 0.6094 | yes |
| Survivor | 805 | 0.5792 | 0.5784 | yes |
| Statistician | 871 | 0.7199 | 0.7075 | yes |

- Held-out log-loss 0.56622 vs. all-equal 0.69315.
- Live-path probe (Statistician, 400 games): final 1606.7 vs. fitted 1626.9, RD 30.9 (limit 2 × RD = 61.8).
- Synthetic recovery: worst |fitted − truth| = 1.57 SE (limit 3).
- Golden 500-game run: `e8040005dbf90d6622e17966aa012643ef0e622847876e79493e6ad6c0f755ef` (repeat identical).

## Notes

- `Genetic` is not calibrated: its genome is trained on the server's data volume, not committed, so it has no reproducible fit and no fixed rating.
- SE is the composite-likelihood standard error, which ignores the correlation between pairs in one game, so it is optimistic; the seed spread is the honest variability. Fixed σ is floored at 0.5 (20 display points).
- Regenerate with `cargo run --release -p skyjo-calibrate -- run --engine-build <sha>`; re-bind to a deployed build with `skyjo-calibrate restamp`.
