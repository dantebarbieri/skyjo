#!/usr/bin/env bash
# Fail if common British spellings appear in tracked files; the project uses
# American English. Vendored, generated and lock files are skipped.
# Usage: scripts/check-american-spelling.sh
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

stems='colour|behaviour|favour|honour|labour|neighbour|flavour|humour|rumour|endeavour'
stems+='|centre|theatre|fibre|litre'
stems+='|cancell|travell|modell|labell|signall|levell|fuell|tunnell|channell'
stems+='|grey|defence|offence|licence|pretence|whilst|learnt|spelt'
stems+='|judgement|artefact|catalogue|programme(?!r)|analys(?:e|ed|ing)\b'
ize='initiali|seriali|deseriali|normali|optimi|organi|recogni|reali|minimi|maximi'
ize+='|customi|synchroni|prioriti|authori|finali|summari|categori|visuali|utili'
ize+='|randomi|parametri|tokeni|saniti|memoi|stabili|standardi|speciali|generali'
ize+='|apologi|emphasi|critici|capitali|materiali|personali|centrali|locali|penali'
pattern="\\b(?:(?:${stems})|(?:${ize})(?:se|sed|ses|sing|sation|sations|ser|sers)\\b)"

if matches=$(git grep -n -i -I -P "$pattern" -- . \
  ':(exclude)frontend/vendor/**' \
  ':(exclude)frontend/pnpm-lock.yaml' \
  ':(exclude)Cargo.lock' \
  ':(exclude)scripts/check-american-spelling.sh'); then
  echo "British spellings found; use American English:" >&2
  echo "$matches" >&2
  exit 1
fi
echo "No British spellings found."
