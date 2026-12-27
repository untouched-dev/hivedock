#!/bin/bash
# AmberDAV Sidecar Helper - Service ist Teil der Haupt-docker-compose.yml
# (Traefik Let's Encrypt wie HiveDock: https://dav.untouched.dev)
set -euo pipefail

usage() {
    cat <<USAGE
AmberDAV Sidecar Helper (Service in docker-compose.yml)

Usage: $0 <command>
  start     docker compose up -d (HiveDock + AmberDAV)
  stop      docker compose down
  restart   docker compose restart amberdav
  logs      docker compose logs -f amberdav
  shell     Shell im AmberDAV-Container
  status    docker compose ps + Traefik-Router
  config    docker compose config --services validieren

Passwort: /srv/workspace/secrets/hivedock/amberdav.env (chmod 600, AMBERDAV_PASSWORD=...)
Zugriff:  https://dav.untouched.dev  /  WebDAV: https://dav.untouched.dev/dav
USAGE
    exit 1
}

case "${1:-}" in
    start)   docker compose up -d ;;
    stop)    docker compose down ;;
    restart) docker compose restart amberdav ;;
    logs)    docker compose logs -f amberdav ;;
    shell)   docker exec -it hivedock-amberdav /bin/sh ;;
    status)  docker compose ps ;;
    config)  docker compose config --quiet && echo "OK: $(docker compose config --services | tr '\n' ' ')" ;;
    *)       usage ;;
esac
