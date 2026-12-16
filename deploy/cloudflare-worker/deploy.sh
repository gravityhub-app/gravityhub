#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

WORKER_NAME="${1:-gravityhub-hub}"
DB_NAME="${2:-gravityhub-family}"

echo "[1/5] Checking wrangler CLI..."
command -v wrangler >/dev/null 2>&1 || npm install -g wrangler

echo "[2/5] Checking Cloudflare login..."
wrangler whoami >/dev/null 2>&1 || wrangler login

echo "[3/5] Creating or locating D1 database ($DB_NAME)..."
D1_OUT="$(wrangler d1 create "$DB_NAME" 2>&1 || true)"
DB_ID="$(echo "$D1_OUT" | sed -n 's/.*database_id = "\([a-f0-9-]*\)".*/\1/p' | head -n 1)"
if [ -z "$DB_ID" ]; then
  DB_ID="$(wrangler d1 list --json | node -e 'const fs=require("fs");const list=JSON.parse(fs.readFileSync(0,"utf8"));const f=list.find(x=>x.name===process.argv[1]);console.log(f?f.uuid:"")' "$DB_NAME")"
fi
if [ -z "$DB_ID" ]; then
  echo "Failed to resolve D1 database_id" >&2
  exit 1
fi

cat > wrangler.local.toml <<EOF
name = "$WORKER_NAME"
main = "worker.js"
compatibility_date = "2025-01-01"

[[d1_databases]]
binding = "FAMILY_DB"
database_name = "$DB_NAME"
database_id = "$DB_ID"
migrations_dir = "migrations"

[triggers]
crons = ["*/30 * * * *"]
EOF

echo "[4/5] Applying D1 schema migration..."
wrangler d1 execute "$DB_NAME" --remote --file="./migrations/0001_family_init.sql" --config="./wrangler.local.toml"

echo "[5/5] Deploying Worker..."
SECRET="$(openssl rand -hex 24)"
printf '%s' "$SECRET" | wrangler secret put FAMILY_DEPLOY_SECRET --config="./wrangler.local.toml"
wrangler deploy --config="./wrangler.local.toml"

echo ""
echo "================ DEPLOYMENT COMPLETE ================"
echo "FAMILY_DEPLOY_SECRET: $SECRET"
echo "Paste your Worker URL + this secret into GravityHub -> Family Group -> Create Group."
