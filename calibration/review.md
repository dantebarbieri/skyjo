# Skyjo single-game review, `skyjo-1`

Grandmaster agreement is a separate count. For Standard tables with a trained policy, the review asks the frozen strategy to draw from the visible position, then to play the card the player actually drew. Each reviewed decision counts once if the strategy returns a legal move. Matches require the exact action and position, even when several plays have equal immediate value. This comparison has no effect on grades, draw luck, the Elo estimate or the private summary.

The reference scale is the [FFA display rating](skyjo-ffa.md) of ten bots. The UI calls this approximate Elo. The scale is anchored at Greedy = 1500. Random has no calibrated rating. No game result, opponent identity, account rating or previous game enters the estimate.

Run `cargo run -j2 --release -p skyjo-core --example review_calibration` to reproduce the observations. Columns: game index, player count, reference rating, decision count, mean loss and agreement fraction. Standard rules, seeds 95000–96399, rotating 2–8 seats. Fit games 0–1049; hold out games 1050–1399. The same policies play both sets. This tests repeatability across deals; humans and unfamiliar policies could have substantially larger errors.

For each committed turn, compare draw sources by averaging the best available placement for each possible draw, then compare placements given the card actually drawn. Prices are immediate reductions in expected board points including clears. A flip leaves the prior expectation unchanged except for potential clears. Unseen frequencies assume exchangeability; skip blind draws at a reshuffle. Luck sums the best placement value after each blind draw minus its expectation before drawing. It omits opening and flip luck. No rollout, denial, tempo, end penalty or final rank is priced. Statistician provides a second comparison using its own strategy view, with a fixed tie-breaking seed. Equal immediate values within 0.01 count as agreement. Skip decisions with no material alternatives.

For seats with at least 24 decisions, group by `floor(10 × (1 − agreement + 0.15 × mean loss))`. Loss is the shortfall from the best immediate option capped at 10 per decision. The weights and thresholds are heuristics. Keep bins with at least 100 training seats. Use rounded mean reference rating and a rough band of ±1.65 sample standard deviations rounded to an integer, minimum ±100 to allow for model error.

| Bin | Training seats | Rating | Half-width |
|---:|---:|---:|---:|
|0|522|1626|100|
|1|199|1506|100|
|2|985|1500|100|
|3|1182|1479|127|
|4|652|1397|261|
|5|397|1252|281|
|6|319|1155|166|
|7|290|1137|112|
|8|256|1118|100|
|9|132|1106|100|

Of 1,750 held-out seats, 1,637 received estimates. Mean absolute error was 54.1 display points; 96.4% of reference ratings fell inside the bands. These are descriptive ranges without a guaranteed coverage level. Refit and bump the analyzer version if the strategy, scoring or reference ratings change.
