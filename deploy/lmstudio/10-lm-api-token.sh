#!/bin/bash
# linuxserver custom init hook: seed the llmster API token from the
# compose secret before the s6 llmster service starts (it reads its
# token store once at startup). Fail-closed: a missing/invalid secret
# stops container init instead of exposing the API unauthenticated.
exec python3 /opt/hivedock-lmstudio/lm_token.py
