#!/usr/bin/env python3
"""Seed the llmster API token store from a Docker secret (fail-closed).

Runs as a linuxserver /custom-cont-init.d hook inside the arasemco
lmstudio image, before the s6 services start llmster. Port of the
token-store logic from docker-llmster/start.sh (treyturner), stdlib-only
because the webui image ships python3 but neither jq nor openssl.

The token comes from LM_API_TOKEN_FILE (default /run/secrets/lm_api_token,
a compose secret — never plaintext in the compose file). The store is
llmster's SuperJSON-wrapped permissions file; only the entry labeled
below is managed, tokens created in the desktop GUI are kept.
"""
import base64
import hashlib
import json
import os
import re
import sys
import time

LABEL = "LM_API_TOKEN (hivedock compose secret)"
STORE = "/config/.lmstudio/internal/permissions-store.json"
OWNER_UID = 911  # image user `abc`
TOKEN_RE = re.compile(r"^sk-lm-([A-Za-z0-9]{8}):([A-Za-z0-9]{20})$")


def fail(message: str) -> int:
    print(f"[lm-token] ERROR: {message}", file=sys.stderr)
    return 1


def main() -> int:
    secret_path = os.environ.get("LM_API_TOKEN_FILE", "/run/secrets/lm_api_token")
    try:
        with open(secret_path, encoding="utf-8") as fh:
            token = "".join(fh.read().split())
    except OSError:
        return fail(f"API token secret not readable at {secret_path}; refusing to start llmster without auth")

    match = TOKEN_RE.match(token)
    if not match:
        return fail("LM API token must match sk-lm-<8 alnum>:<20 alnum>")
    client_id, passkey = match.groups()
    passkey_hash = base64.b64encode(hashlib.sha512(passkey.encode()).digest()).decode()

    current = {"json": {"tokenMode": "disabled", "tokens": [], "serverPermissions": {}}}
    if os.path.exists(STORE) and os.path.getsize(STORE) > 0:
        try:
            with open(STORE, encoding="utf-8") as fh:
                loaded = json.load(fh)
            if not isinstance(loaded.get("json"), dict):
                raise ValueError("top-level .json is not an object")
            current = loaded
        except (OSError, ValueError) as exc:
            return fail(f"refusing to modify unrecognized API token store {STORE}: {exc}")

    inner = current["json"]
    tokens = inner.get("tokens") or []
    previous = next(
        (t for t in tokens if t.get("label") == LABEL and t.get("clientIdentifier") == client_id
         and t.get("clientPasskeySHA512Base64") == passkey_hash),
        None,
    )
    inner["tokenMode"] = "required"
    inner["serverPermissions"] = inner.get("serverPermissions") or {}
    inner["tokens"] = [
        t for t in tokens
        if t.get("label") != LABEL and t.get("clientIdentifier") != client_id
    ] + [{
        "clientIdentifier": client_id,
        "clientPasskeySHA512Base64": passkey_hash,
        "label": LABEL,
        "createdAt": (previous or {}).get("createdAt", int(time.time() * 1000)),
        "lastUsedAt": (previous or {}).get("lastUsedAt"),
        "permissions": (previous or {}).get("permissions") or {},
    }]

    os.makedirs(os.path.dirname(STORE), exist_ok=True)
    tmp = f"{STORE}.tmp{os.getpid()}"
    with open(tmp, "w", encoding="utf-8") as fh:
        fh.write(json.dumps(current) + "\n")
    os.chmod(tmp, 0o600)
    try:
        os.chown(tmp, OWNER_UID, OWNER_UID)
    except PermissionError:
        pass  # running as abc already in some layouts; store stays writable by owner
    os.replace(tmp, STORE)
    print("[lm-token] llmster API token store seeded from secret (auth required)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
