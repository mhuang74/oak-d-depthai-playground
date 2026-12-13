#!/usr/bin/env bash
# Run one host program against the OAK-D-IoT-40 RVC2 in a throwaway container.
# Exactly one process may own the device; this script refuses to start while an
# oak-* container is running unless --force is given.
set -euo pipefail

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)

usage() {
  cat <<'EOF'
Usage: start.sh [--force] [--dry-run] <project> [--] [project args...]

Projects:
  posture_coach   Hold the BlazePose landmark pipeline on the RVC2 (container
                  oak-posture); the ESP32 serves the squat page at
                  http://posture.local/.
  3d_wireframe    Serve the stereo depth wireframe page (container oak-3d).
  jpeg_webserver  Upload the MJPEG-over-SPI pipeline (container oak-host).

Options (before <project>):
  --force     Stop any running oak-* container first (SIGTERM, then remove).
  --dry-run   Print the docker command instead of running it.
  -h, --help  Show this help.

Arguments after <project> go to that project's host/main.py. For 3d_wireframe,
--host is forced to 0.0.0.0 inside the container; --port N is published and used.
EOF
}

die() {
  echo "start.sh: $*" >&2
  exit 1
}

usage_error() {
  echo "start.sh: $*" >&2
  echo >&2
  usage >&2
  exit 2
}

force=0
dry_run=0
while (( $# )); do
  case $1 in
    --force) force=1; shift ;;
    --dry-run) dry_run=1; shift ;;
    -h|--help) usage; exit 0 ;;
    -*) usage_error "unknown option: $1" ;;
    *) break ;;
  esac
done

if (( $# == 0 )); then
  usage >&2
  exit 2
fi

project=$1
shift
if [[ ${1-} == -- ]]; then
  shift
fi

case $project in
  posture_coach)
    container=oak-posture
    host_dir=$repo_root/posture_coach/host
    inner='apt-get update && apt-get install -y --no-install-recommends libusb-1.0-0 && pip install --no-cache-dir -r requirements.txt && exec python -u main.py "$@"'
    forward=1
    ;;
  jpeg_webserver)
    container=oak-host
    host_dir=$repo_root/jpeg_webserver/host
    inner='apt-get update && apt-get install -y --no-install-recommends libusb-1.0-0 && pip install --no-cache-dir depthai==2.30.0 && exec python main.py'
    forward=0
    (( $# == 0 )) || usage_error "jpeg_webserver takes no arguments"
    ;;
  3d_wireframe)
    container=oak-3d
    host_dir=$repo_root/3d_wireframe/host
    forward=1
    port=8081
    prog_args=()
    args=("$@")
    i=0
    while (( i < ${#args[@]} )); do
      arg=${args[i]}
      case $arg in
        --port)
          if (( i + 1 >= ${#args[@]} )); then
            usage_error "--port needs a value"
          fi
          raw_port=${args[i+1]}
          (( i += 2 ))
          ;;
        --port=*)
          raw_port=${arg#--port=}
          (( i += 1 ))
          ;;
        --host)
          if (( i + 1 >= ${#args[@]} )); then
            usage_error "--host needs a value"
          fi
          (( i += 2 ))
          ;;
        --host=*)
          (( i += 1 ))
          ;;
        *)
          prog_args+=("$arg")
          (( i += 1 ))
          ;;
      esac
    done
    if [[ -n ${raw_port-} ]]; then
      if [[ ! $raw_port =~ ^[0-9]+$ ]]; then
        usage_error "invalid --port: $raw_port"
      fi
      port=$((10#$raw_port))
      if (( port < 1 || port > 65535 )); then
        usage_error "invalid --port: $raw_port"
      fi
    fi
    inner="apt-get update && apt-get install -y --no-install-recommends libusb-1.0-0 && pip install --no-cache-dir -r requirements.txt && exec python -u main.py --host 0.0.0.0 --port $port \"\$@\""
    ;;
  *)
    usage_error "unknown project: $project"
    ;;
esac

docker_args=(docker run --rm --name "$container" --privileged
  -v /dev/bus/usb:/dev/bus/usb -v "$host_dir:/app" -w /app)

case $project in
  posture_coach)
    docker_args+=(python:3.12-slim bash -lc "$inner" oak-start "$@")
    announce="posture_coach: squat page http://posture.local/ (SoftAP 192.168.4.1); Ctrl-C stops"
    ;;
  jpeg_webserver)
    docker_args+=(python:3.12-slim bash -lc "$inner")
    announce='jpeg_webserver: page http://<board-ip>/ (read "WIFI: got IP" on /dev/ttyUSB0 at 115200 baud); Ctrl-C stops'
    ;;
  3d_wireframe)
    docker_args+=(-p "0.0.0.0:$port:$port")
    if (( ${#prog_args[@]} )); then
      docker_args+=(python:3.12-slim bash -lc "$inner" oak-start "${prog_args[@]}")
    else
      docker_args+=(python:3.12-slim bash -lc "$inner" oak-start)
    fi
    announce="3d_wireframe: page http://localhost:$port/; Ctrl-C stops"
    ;;
esac

if (( dry_run )); then
  printf '%q ' "${docker_args[@]}"
  printf '\n'
  exit 0
fi

command -v docker >/dev/null 2>&1 \
  || die "docker is not installed"
docker info >/dev/null 2>&1 \
  || die "docker daemon is not reachable (is it running and are you in the docker group?)"
[[ -d /dev/bus/usb ]] \
  || die "/dev/bus/usb is missing; attach the OAK-D-IoT"
[[ -d $host_dir ]] \
  || die "missing host directory: $host_dir"

mapfile -t running < <(docker ps --format '{{.Names}}' | grep -E '^oak-' || true)
if (( ${#running[@]} )); then
  if (( force )); then
    echo "start.sh: stopping ${running[*]}" >&2
    docker stop "${running[@]}" >/dev/null 2>&1 || true
    docker rm -f "${running[@]}" >/dev/null 2>&1 || true
  else
    die "RVC2 already held by: ${running[*]}; stop with 'docker stop ${running[*]}' or rerun with --force"
  fi
fi

if docker ps -a --format '{{.Names}}' | grep -qx -- "$container"; then
  docker rm -f "$container" >/dev/null 2>&1 || true
fi

echo "$announce"
exec "${docker_args[@]}"
