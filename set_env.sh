#!/bin/sh
# Source the ESP-IDF v6.1.1 environment into the current shell.
# Usage:  . ./set_env.sh          (POSIX sh, dash, ksh, zsh)
#         source ./set_env.sh     (bash, zsh)
# Executing this file cannot configure the parent shell and is an error.

_idf_activate="/home/mhuang/.espressif/tools/activate_idf_v6.1.1.sh"

# Sourced-vs-executed detection: bash knows the real file path, zsh reports
# eval context, other POSIX shells only expose $0.
if [ -n "${ZSH_VERSION-}" ]; then
    case ":${ZSH_EVAL_CONTEXT-}:" in
        *:file:*) _set_env_sourced=1 ;;
        *)        _set_env_sourced=0 ;;
    esac
elif [ -n "${BASH_VERSION-}" ]; then
    if [ "${BASH_SOURCE[0]}" != "$0" ]; then
        _set_env_sourced=1
    else
        _set_env_sourced=0
    fi
else
    # Executed as `sh set_env.sh` / `dash set_env.sh`: $0 names this script.
    # Any other $0 is the shell name (interactive sourcing) or the caller's
    # path (sourcing from a script), both of which are sourced invocations.
    case ${0##*/} in
        set_env.sh) _set_env_sourced=0 ;;
        *)          _set_env_sourced=1 ;;
    esac
fi

if [ "$_set_env_sourced" -ne 1 ]; then
    printf '%s\n' "set_env.sh must be sourced, not executed:" >&2
    printf '%s\n' "  . ./set_env.sh          # POSIX sh, dash, ksh, zsh" >&2
    printf '%s\n' "  source ./set_env.sh     # bash, zsh" >&2
    unset _set_env_sourced _idf_activate
    exit 1
fi

if [ ! -r "$_idf_activate" ]; then
    printf 'ESP-IDF environment script not found or unreadable: %s\n' "$_idf_activate" >&2
    unset _set_env_sourced _idf_activate
    return 1
fi

# Arguments are intentionally not forwarded: the activate script's `-e` mode
# calls `exit`, which would close the shell that sourced this file.
. "$_idf_activate"
_set_env_status=$?
unset _set_env_sourced _idf_activate
if [ "$_set_env_status" -ne 0 ]; then
    unset _set_env_status
    return 1
fi
unset _set_env_status

# ESP-IDF's Python is a linuxbrew build that rejects the C.UTF-8 locale name.
# With an unusable LC_ALL/LC_CTYPE in the environment the interpreter keeps the
# C locale, idf.py's Unicode check fails and it re-executes itself without end.
# Probe once with the venv interpreter; only if its locale is not UTF-8, switch
# to a UTF-8 locale that interpreter accepts.
_set_env_py="${IDF_PYTHON_ENV_PATH-}/bin/python"
_set_env_probe='import locale,sys; enc=locale.getlocale()[1] or ""; sys.exit(0 if enc.lower().startswith("utf") else 1)'
if [ -x "$_set_env_py" ] && ! "$_set_env_py" -c "$_set_env_probe" 2>/dev/null; then
    _set_env_locale_ok=0
    for _set_env_locale in C.UTF-8 en_US.UTF-8; do
        if env -u LC_ALL LC_CTYPE="$_set_env_locale" "$_set_env_py" -c "$_set_env_probe" 2>/dev/null; then
            unset LC_ALL
            LC_CTYPE="$_set_env_locale"
            export LC_CTYPE
            printf 'ESP-IDF Python locale repaired: LC_ALL unset, LC_CTYPE=%s\n' "$_set_env_locale"
            _set_env_locale_ok=1
            break
        fi
    done
    if [ "$_set_env_locale_ok" -eq 0 ]; then
        printf 'warning: no UTF-8 locale accepted by the ESP-IDF Python; idf.py may re-execute itself endlessly. Build with cmake/ninja instead.\n' >&2
    fi
fi
unset _set_env_py _set_env_probe _set_env_locale _set_env_locale_ok
return 0
