#!/usr/bin/env bash
# Skyjo backup restore test (accounts design §13.4, §14).
#
# Restores a skyjo_postgres dump into a throwaway Postgres container, checks
# that the schema and data came back, and optionally boots a skyjo-server
# image against the restored copy. Passing is the gate before the Skyjo
# account migration and any public launch.
#
#   scripts/restore-test.sh --dump /var/backups/postgres/skyjo.sql.gz \
#       [--image skyjo:live] [--source-container skyjo-db]
#
# --dump FILE             plain SQL (.sql, .sql.gz, .sql.zst) or pg_dump custom
#                         format (detected by its PGDMP header).
# --source-container NAME take the dump now from this running Postgres
#                         container instead (pg_dump -Fc), and compare row
#                         counts against it.
# --image IMAGE           also run `game-admin check-compat` (on the copy as
#                         restored, then again after skyjo-server from IMAGE
#                         has booted and migrated it), and require the
#                         server's health check to pass. Then, on the migrated
#                         copy, `game-admin check-stored` opens every finished
#                         game, replay, shared link, running game and lobby. It
#                         prints counts, never names or room codes.
# --pg-image IMAGE        scratch Postgres image (default postgres:17-alpine,
#                         matching docker-compose.yml).
# --db/--user NAME        database and role (default skyjo/skyjo).
# --keep                  leave the scratch containers running for inspection.
#
# Exits 0 when every check passes, 1 when one fails, 2 on usage errors.
# Needs only docker; every psql call runs inside the scratch container.

set -euo pipefail

DUMP=""
SOURCE=""
IMAGE=""
PG_IMAGE="postgres:17-alpine"
DB="skyjo"
DB_USER="skyjo"
KEEP=0

usage() { sed -n '2,29p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }

while [ $# -gt 0 ]; do
    case "$1" in
        --dump) DUMP="$2"; shift 2 ;;
        --source-container) SOURCE="$2"; shift 2 ;;
        --image) IMAGE="$2"; shift 2 ;;
        --pg-image) PG_IMAGE="$2"; shift 2 ;;
        --db) DB="$2"; shift 2 ;;
        --user) DB_USER="$2"; shift 2 ;;
        --keep) KEEP=1; shift ;;
        -h|--help) usage ;;
        *) echo "unknown argument: $1" >&2; usage ;;
    esac
done
if [ -z "$DUMP" ] && [ -z "$SOURCE" ]; then
    echo "need --dump FILE or --source-container NAME" >&2
    usage
fi
if [ -n "$DUMP" ] && [ ! -r "$DUMP" ]; then
    echo "cannot read dump: $DUMP" >&2
    exit 2
fi

SCRATCH="skyjo-restore-test-$$"
SERVER="${SCRATCH}-server"
WORK="$(mktemp -d)"
FAILED=0

cleanup() {
    if [ "$KEEP" = 1 ]; then
        echo "kept: docker rm -f $SCRATCH $SERVER; rm -rf $WORK"
        return
    fi
    docker rm -f "$SERVER" "$SCRATCH" >/dev/null 2>&1 || true
    rm -rf "$WORK"
}
trap cleanup EXIT

log() { printf '[restore-test] %s\n' "$*"; }
fail() { printf '[restore-test] FAIL: %s\n' "$*"; FAILED=1; }
pass() { printf '[restore-test] ok: %s\n' "$*"; }

# Row counts for every table in the public schema, as "table count" lines.
COUNT_SQL="SELECT format('SELECT %L, count(*) FROM %I', tablename, tablename)
           FROM pg_tables WHERE schemaname = 'public' ORDER BY tablename \\gexec"
counts() { # container
    docker exec -i "$1" psql -X -q -At -F ' ' -U "$DB_USER" -d "$DB" <<<"$COUNT_SQL" | LC_ALL=C sort
}

if [ -n "$SOURCE" ]; then
    log "dumping $DB from $SOURCE"
    DUMP="$WORK/source.dump"
    # pg_dump reads one snapshot, but the live database may be written while
    # it runs; counts taken just before and after bound what it can contain.
    counts "$SOURCE" >"$WORK/source.before"
    docker exec "$SOURCE" pg_dump -U "$DB_USER" -d "$DB" -Fc >"$DUMP"
    counts "$SOURCE" >"$WORK/source.after"
fi

log "starting scratch $PG_IMAGE as $SCRATCH"
docker run -d --name "$SCRATCH" \
    -e POSTGRES_DB="$DB" -e POSTGRES_USER="$DB_USER" -e POSTGRES_PASSWORD=restore-test \
    "$PG_IMAGE" >/dev/null
for _ in $(seq 1 60); do
    # The entrypoint restarts Postgres once after initdb; wait for the real one.
    if docker exec "$SCRATCH" pg_isready -q -U "$DB_USER" -d "$DB" -h 127.0.0.1 2>/dev/null; then
        break
    fi
    sleep 1
done
docker exec "$SCRATCH" pg_isready -q -U "$DB_USER" -d "$DB" -h 127.0.0.1 \
    || { echo "scratch Postgres never became ready" >&2; exit 1; }

log "restoring $DUMP"
START=$(date +%s)
if [ "$(head -c 5 "$DUMP" | tr -d '\000')" = "PGDMP" ]; then
    docker exec -i "$SCRATCH" pg_restore --no-owner --role="$DB_USER" --exit-on-error \
        -U "$DB_USER" -d "$DB" <"$DUMP"
else
    case "$DUMP" in
        *.gz) cat_dump() { gzip -dc "$DUMP"; } ;;
        *.zst) cat_dump() { zstd -dc "$DUMP"; } ;;
        *) cat_dump() { cat "$DUMP"; } ;;
    esac
    cat_dump | docker exec -i "$SCRATCH" psql -X -q -v ON_ERROR_STOP=1 \
        -U "$DB_USER" -d "$DB" >/dev/null
fi
pass "restored in $(($(date +%s) - START)) s"

q() { docker exec -i "$SCRATCH" psql -X -q -At -U "$DB_USER" -d "$DB" -c "$1"; }

# Schema: every migration the server recorded, and the core tables.
MIGRATIONS=$(q "SELECT string_agg(name, ' ' ORDER BY name) FROM _migrations" 2>/dev/null || true)
if [ -z "$MIGRATIONS" ]; then
    fail "_migrations table missing or empty"
else
    pass "migrations: $MIGRATIONS"
fi
for t in users games game_players game_rounds round_scores room_snapshots; do
    if [ "$(q "SELECT to_regclass('public.$t') IS NOT NULL")" = "t" ]; then
        pass "table $t present"
    else
        fail "table $t missing"
    fi
done
case " $MIGRATIONS " in
    *" 006_resume "*)
        for t in game_rooms game_actions game_replays; do
            [ "$(q "SELECT to_regclass('public.$t') IS NOT NULL")" = "t" ] \
                || fail "table $t missing although 006_resume is recorded"
        done ;;
esac

# Data the account migration depends on: users and their password hashes.
USERS=$(q "SELECT count(*) FROM users")
HASHED=$(q "SELECT count(*) FROM users WHERE password_hash LIKE '\$argon2%'")
log "users: $USERS ($HASHED with argon2 hashes)"
[ "$USERS" = "$HASHED" ] || fail "$((USERS - HASHED)) users without an argon2 password_hash"
ORPHANS=$(q "SELECT count(*) FROM game_players gp
             WHERE gp.user_id IS NOT NULL
               AND NOT EXISTS (SELECT 1 FROM users u WHERE u.id = gp.user_id)")
[ "$ORPHANS" = 0 ] && pass "game_players.user_id references intact" \
    || fail "$ORPHANS game_players rows reference missing users"

counts "$SCRATCH" >"$WORK/restored.counts"
log "restored row counts:"
sed 's/^/    /' "$WORK/restored.counts"
if [ -f "$WORK/source.before" ]; then
    MISMATCH=$(LC_ALL=C join -a 1 -a 2 -e missing -o 0,1.2,1.3,2.2 \
        <(LC_ALL=C join -a 1 -a 2 -e missing -o 0,1.2,2.2 "$WORK/source.before" "$WORK/source.after") \
        "$WORK/restored.counts" |
        awk '$2 == "missing" || $3 == "missing" { print; next }
             { lo = $2 < $3 ? $2 : $3; hi = $2 < $3 ? $3 : $2;
               if ($4 == "missing" || $4 < lo || $4 > hi) print }')
    if [ -z "$MISMATCH" ]; then
        pass "row counts match $SOURCE"
    else
        fail "row counts differ from $SOURCE (table before after restored):"
        printf '%s\n' "$MISMATCH" | sed 's/^/    /'
    fi
fi

if [ -n "$IMAGE" ]; then
    URL="postgres://$DB_USER:restore-test@127.0.0.1:5432/$DB"
    check_compat() {
        log "check-compat with $IMAGE ($1)"
        if docker run --rm --network "container:$SCRATCH" -e DATABASE_URL="$URL" \
            "$IMAGE" game-admin check-compat; then
            pass "check-compat ($1)"
        else
            fail "check-compat ($1): active games this image can't resume"
        fi
    }

    # As restored, i.e. the live schema the deploy gate will see (it may
    # predate the image's migrations; check-compat never migrates).
    check_compat "as restored"

    log "starting skyjo-server from $IMAGE against the restored copy (runs migrations)"
    docker run -d --name "$SERVER" --network "container:$SCRATCH" \
        -e DATABASE_URL="$URL" -e SKYJO_JWT_SECRET=restore-test \
        "$IMAGE" >/dev/null
    HEALTHY=0
    for _ in $(seq 1 60); do
        if docker exec "$SERVER" curl -fsS --max-time 2 http://127.0.0.1:8080/api/health >/dev/null 2>&1; then
            HEALTHY=1
            break
        fi
        if [ "$(docker inspect -f '{{.State.Running}}' "$SERVER")" != true ]; then
            break
        fi
        sleep 1
    done
    if [ "$HEALTHY" = 1 ]; then
        pass "skyjo-server healthy on the restored database"
        # Again on the migrated copy, so the image's migrations are
        # exercised against real data.
        check_compat "after migration boot"

        log "check-stored with $IMAGE"
        if docker run --rm --network "container:$SCRATCH" -e DATABASE_URL="$URL" \
            "$IMAGE" game-admin check-stored; then
            pass "check-stored: everything opens"
        else
            fail "check-stored: see the problems above"
        fi
    else
        fail "skyjo-server not healthy within 60 s"
        docker logs --tail 40 "$SERVER" 2>&1 | sed 's/^/    /'
    fi
fi

if [ "$FAILED" = 0 ]; then
    log "PASS"
else
    log "FAILED"
fi
exit "$FAILED"
