#!/usr/bin/env python3
"""Read-only security invariants for a running monolith.

Adapted from the v9.2 `check-cache-invariants.py` after checking which of those checks still
apply to this fork. The original script minted a viewer token from a v9 compose file and bumped
`updated_at`; both are environment-specific, so this version keeps only what is portable and
non-mutating:

  * `/debug/*` requires an admin token and never exposes a DSN or a password;
  * the query cache is per-connection, has no env TTL fallback; the entry cache is
    revision-validated and bounded; the fields cache is off;
  * a spoofed `x-dl-tenantid` is rejected on both the engine and control-api paths;
  * malformed entry ids are a 4xx, not a 502;
  * `/private/*` still requires the master token from the host;
  * failed sign-ins are throttled (429 + Retry-After) without locking other IPs out.

Usage:
    python3 scripts/security_smoke.py
"""
from __future__ import annotations

import argparse
import json
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
# The tenant/entry checks run before any real lookup, so no business object ids are needed.
DATASET = "aaaaaaaaaaaaa"
CHART = "security-smoke"
TIMEOUT = 30


class Failure(AssertionError):
    pass


def request(url: str, method: str = "GET", body=None, headers=None, timeout: int = TIMEOUT):
    merged = {"Accept": "application/json"}
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        merged["Content-Type"] = "application/json"
    merged.update(headers or {})
    req = urllib.request.Request(url, method=method, data=data, headers=merged)
    try:
        response = urllib.request.urlopen(req, timeout=timeout)
        raw = response.read()
        return response.status, raw, response.headers
    except urllib.error.HTTPError as error:
        return error.code, error.read(), error.headers


def signin(auth_url: str, login: str, password: str, ip: str | None = None) -> str:
    headers = {"Content-Type": "application/json"}
    if ip:
        headers["x-forwarded-for"] = ip
    status, raw, response_headers = request(
        f"{auth_url}/signin", "POST", {"login": login, "password": password}, headers
    )
    if status != 200:
        raise Failure(f"signin failed: HTTP {status} {raw[:160]!r}")
    cookie = next(
        (value for value in (response_headers.get_all("Set-Cookie") or []) if value.startswith("auth=")),
        None,
    )
    if cookie is None:
        raise Failure("signin returned no auth cookie")
    payload = json.loads(urllib.parse.unquote(cookie.split(";", 1)[0][len("auth="):]))
    return payload["accessToken"]


def check(name: str, condition: bool, detail: str = "") -> None:
    print(f"{'PASS' if condition else 'FAIL'}  {name}" + (f"  ({detail})" if detail else ""))
    if not condition:
        raise Failure(name)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base-url", default="http://127.0.0.1:8099")
    parser.add_argument("--auth-url", default="http://127.0.0.1:8097")
    parser.add_argument("--login", default="admin")
    parser.add_argument("--password", default="admin")
    parser.add_argument("--dataset-id", default=DATASET)
    parser.add_argument("--chart-id", default=CHART)
    parser.add_argument("--workbook-id", default="security-smoke")
    args = parser.parse_args()

    base = args.base_url
    token = signin(args.auth_url, args.login, args.password, "203.0.113.10")
    auth = {"Authorization": f"Bearer {token}"}

    status, _, _ = request(f"{base}/debug/cache")
    check("debug cache without token -> 401", status == 401, str(status))

    status, raw, _ = request(f"{base}/debug/cache", headers=auth)
    check("debug cache with admin -> 200", status == 200, str(status))
    body = raw.decode("utf-8", "replace")
    check("debug cache does not leak a DSN", "postgres://" not in body and "postgresql://" not in body)
    check("debug cache does not leak a password", "password" not in body.lower())
    cache = json.loads(body)
    check("query cache is per-connection", cache["query_cache"]["master"] == "per_connection")
    check("query cache has no env TTL fallback", cache["query_cache"]["default_ttl_secs"] is None)
    check("entry cache is revision-validated", cache["entry_cache"]["validated"] is True)
    check(
        "entry cache is bounded",
        int(cache["entry_cache"]["size"]) <= int(cache["entry_cache"]["max"]),
    )
    check("fields cache is disabled", cache["ttl_secs"] == 0, repr(cache["ttl_secs"]))

    status, raw, _ = request(
        f"{base}/api/run",
        "POST",
        {"id": args.chart_id, "params": {}, "responseOptions": {}, "workbookId": args.workbook_id},
        {**auth, "x-dl-tenantid": "evil"},
    )
    check("engine rejects a spoofed tenant", status == 403, str(status))

    status, _, _ = request(f"{base}/api/v1/datasets/{args.dataset_id}", headers={**auth, "x-dl-tenantid": "evil"})
    check("control-api rejects a spoofed tenant", status == 403, str(status))

    status, _, _ = request(f"{base}/private/entries/not-an-id", headers={"x-us-master-token": "us-master-token"})
    check("malformed entry id is a 4xx", 400 <= status < 500, str(status))

    status, _, _ = request(f"{base}/private/entries/{args.chart_id}")
    check("private API without a master token -> 403", status == 403, str(status))

    # Throttling: a unique login + unique client IP so the demo accounts and other callers
    # keep their budget. The first requests are 302, then 429 with Retry-After.
    login = f"ratelimit-{uuid.uuid4().hex[:12]}"
    ip = "203.0.113.77"
    statuses = []
    retry_after = None
    for _ in range(12):
        status, _, headers = request(
            f"{args.auth_url}/signin",
            "POST",
            {"login": login, "password": "wrong"},
            {"Content-Type": "application/json", "x-forwarded-for": ip},
        )
        statuses.append(status)
        retry_after = retry_after or headers.get("Retry-After")
    check("repeated failed sign-ins are throttled", 429 in statuses, str(statuses))
    check("throttle response carries Retry-After", bool(retry_after), repr(retry_after))

    # A different IP is not affected by that bucket.
    ok = signin(args.auth_url, args.login, args.password, "203.0.113.78")
    check("throttling is scoped to the offending IP/login", bool(ok))

    print("PASS security smoke")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Failure as failure:
        print(f"FAIL: {failure}", file=sys.stderr)
        sys.exit(1)
