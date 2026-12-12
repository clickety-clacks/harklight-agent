#!/bin/bash
# Installed and run by Codex, under the user who connected its Harklight account.
set -eu
umask 077

label=net.harklight.codex-listener
service=harklight-codex-listener.service
case "$(uname -s)" in
    Darwin)
        platform=macos
        state="$HOME/Library/Application Support/Harklight/Codex Listener"
        unit="$HOME/Library/LaunchAgents/$label.plist"
        domain="gui/$(id -u)"
        ;;
    Linux)
        platform=linux
        state="${XDG_STATE_HOME:-$HOME/.local/state}/harklight-codex-listener"
        unit="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/$service"
        ;;
    *) exit 1 ;;
esac
listener="$state/listener"
watches="$state/watches"

die() { printf '%s\n' "$*" >&2; exit 1; }

absolute_command() {
    local path
    path=$(type -P "$1") || die "Install $1 before installing the Harklight listener."
    case "$path" in
        /*) printf '%s\n' "$path" ;;
        *) printf '%s/%s\n' "$PWD" "$path" ;;
    esac
}

xml() { printf '%s' "$1" | sed 's/\&/\&amp;/g; s/</\&lt;/g; s/>/\&gt;/g'; }
systemd_word() { printf '"%s"' "$(printf '%s' "$1" | sed 's/[\\"]/\\&/g; s/%/%%/g')"; }

write_unit() {
    local variable value
    local variables=(HOME PATH CODEX_HOME XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME)
    if [[ "$platform" == macos ]]; then
        cat <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key><string>$label</string>
    <key>RunAtLoad</key><true/>
    <key>KeepAlive</key><true/>
    <key>ProgramArguments</key>
    <array>
        <string>/bin/bash</string>
        <string>$(xml "$listener")</string>
        <string>serve</string>
        <string>$(xml "$agent")</string>
        <string>$(xml "$codex")</string>
    </array>
    <key>WorkingDirectory</key><string>$(xml "$HOME")</string>
    <key>StandardOutPath</key><string>$(xml "$state/listener.log")</string>
    <key>StandardErrorPath</key><string>$(xml "$state/listener.log")</string>
    <key>EnvironmentVariables</key>
    <dict>
PLIST
        for variable in "${variables[@]}"; do
            value=${!variable-}
            [[ -n "$value" ]] && printf '        <key>%s</key><string>%s</string>\n' "$variable" "$(xml "$value")"
        done
        printf '    </dict>\n</dict>\n</plist>\n'
    else
        printf '[Unit]\nDescription=Harklight Codex reply listener\n\n[Service]\n'
        printf 'ExecStart=:/bin/bash %s serve %s %s\n' "$(systemd_word "$listener")" "$(systemd_word "$agent")" "$(systemd_word "$codex")"
        printf 'Restart=on-failure\n'
        for variable in "${variables[@]}"; do
            value=${!variable-}
            [[ -n "$value" ]] && printf 'Environment=%s\n' "$(systemd_word "$variable=$value")"
        done
        printf '\n[Install]\nWantedBy=default.target\n'
    fi
}

install_listener() {
    agent=$(absolute_command harklight-agent)
    codex=$(absolute_command codex)
    mkdir -p "$watches" "$(dirname "$unit")"
    if [[ ! "$0" -ef "$listener" ]]; then
        install -m 700 "$0" "$listener"
    fi
    write_unit > "$unit"
    if [[ "$platform" == macos ]]; then
        launchctl bootout "$domain/$label" 2>/dev/null || :
        launchctl bootstrap "$domain" "$unit"
    else
        if [[ "$(loginctl show-user "$(id -u)" --property=Linger --value)" != yes ]]; then
            if ! loginctl --no-ask-password enable-linger; then
                printf '%s\n' 'Linux denied permission to enable lingering. The listener starts at sign-in. An administrator can enable it at boot with loginctl enable-linger.' >&2
            fi
        fi
        systemctl --user daemon-reload
        systemctl --user enable "$unit"
        systemctl --user restart "$service"
    fi
    printf '%s\n' "$listener"
}

remove_listener() {
    # Remove files before asking the service manager to stop this process.
    if [[ "$platform" == linux && -f "$unit" ]]; then
        systemctl --user disable "$service"
    fi
    rm -f "$unit"
    rm -rf "$state"
    if [[ "$platform" == macos ]]; then
        launchctl bootout "$domain/$label" 2>/dev/null || :
    else
        systemctl --user daemon-reload
        systemctl --user stop --no-block "$service" 2>/dev/null || :
    fi
}

watch_session() {
    local session=$1 watch="$watches/$1" child= code thread output registration
    local result="$runtime/$session.out" errors="$runtime/$session.err"
    local -a start_daemon=("$codex" app-server daemon start)
    if [[ "$platform" == linux ]]; then
        # A shared Codex daemon must outlive the listener that starts it.
        start_daemon=(systemd-run --user --scope --quiet "${start_daemon[@]}")
    fi
    trap 'if [[ -n "$child" ]]; then kill "$child" 2>/dev/null || :; wait "$child" 2>/dev/null || :; fi; exit 0' TERM
    while registration=$(cat "$watch" 2>/dev/null); do
        "$agent" --account codex listen --next --session "$session" > "$result" 2> "$errors" &
        child=$!
        code=0
        wait "$child" || code=$?
        child=
        cat "$errors" >&2
        # The CLI has distinct outcomes for a live revocation frame and for
        # an identity rejected at connection time.
        if { [[ "$code" == 2 ]] && grep -Fxq 'agent feed closed: revoked' "$errors"; } ||
           { [[ "$code" == 1 ]] && grep -Fxq 'this identity is not accepted (revoked or never enrolled)' "$errors"; }; then
            touch "$runtime/revoked"
            return
        fi
        if [[ "$code" != 0 ]]; then
            printf 'Harklight listen failed for session %s (exit %s).\n' "$session" "$code" >&2
            # The Agent handles reconnects itself. A terminal error leaves
            # this watch dormant until Codex registers it again.
            while [[ "$(cat "$watch" 2>/dev/null)" == "$registration" ]]; do
                sleep 1
            done
            continue
        fi
        output=$(cat "$result")
        if [[ -n "$output" ]] && IFS= read -r thread < "$watch"; then
            # queue --resume only resumes through a running shared server.
            "${start_daemon[@]}" &
            child=$!
            code=0
            wait "$child" || code=$?
            if [[ "$code" == 0 ]]; then
                "$codex" queue --thread "$thread" --resume --message "Harklight update for session $session:
$output" &
                child=$!
                wait "$child" || code=$?
            fi
            if [[ "$code" != 0 ]]; then
                printf 'Codex delivery failed for Harklight session %s (thread %s).\n' "$session" "$thread" >&2
            fi
            child=
        fi
    done
}

serve() {
    agent=$1 codex=$2
    local runtime="$state/runtime" watch session index check_at=0
    local -a sessions=() workers=()
    rm -rf "$runtime"
    mkdir "$runtime"
    trap 'for pid in "${workers[@]}"; do kill "$pid" 2>/dev/null || :; done; wait; exit 0' TERM INT
    while [[ -d "$watches" ]]; do
        if [[ -f "$runtime/revoked" ]]; then
            printf '%s\n' 'The Codex Harklight connection was revoked. Removing its listener.' >&2
            remove_listener
            return
        fi
        for index in "${!sessions[@]}"; do
            session=${sessions[index]}
            if [[ ! -f "$watches/$session" ]] || ! kill -0 "${workers[index]}" 2>/dev/null; then
                kill "${workers[index]}" 2>/dev/null || :
                wait "${workers[index]}" 2>/dev/null || :
                unset 'sessions[index]' 'workers[index]'
            fi
        done
        for watch in "$watches"/*; do
            [[ -f "$watch" ]] || continue
            session=${watch##*/}
            for index in "${!sessions[@]}"; do
                [[ "${sessions[index]}" != "$session" ]] || continue 2
            done
            watch_session "$session" &
            sessions+=("$session")
            workers+=("$!")
        done
        # With no watched feed, check the connection without reading or
        # advancing any session's feed.
        if [[ -z "${workers[*]-}" && "$SECONDS" -ge "$check_at" ]]; then
            check_at=$((SECONDS + 60))
            if "$agent" --account codex capabilities > /dev/null 2> "$runtime/capabilities.err"; then
                :
            elif grep -Fxq 'this identity is not accepted (revoked or never enrolled)' "$runtime/capabilities.err"; then
                touch "$runtime/revoked"
                continue
            else
                cat "$runtime/capabilities.err" >&2
            fi
        fi
        sleep 1
    done
}

case "${1:-}" in
    install) install_listener ;;
    uninstall) remove_listener ;;
    status)
        if [[ "$platform" == macos ]]; then
            launchctl print "$domain/$label"
        else
            systemctl --user status "$service"
        fi
        ;;
    watch|unwatch)
        action=$1
        shift
        [[ "${1:-}" == --session && "${2:-}" =~ ^[0-9a-fA-F-]{36}$ ]] ||
            die "Usage: $action --session SESSION [--thread THREAD]"
        session=$2
        shift 2
        if [[ "$action" == watch ]]; then
            [[ $# == 2 && "$1" == --thread && -n "$2" ]] ||
                die 'Usage: watch --session SESSION --thread THREAD'
            [[ -d "$watches" ]] || die 'Install the Harklight listener first.'
            temp=$(mktemp "$watches/.watch.XXXXXX")
            printf '%s\n%s\n' "$2" "${temp##*/}" > "$temp"
            mv -f "$temp" "$watches/$session"
        else
            [[ $# == 0 ]] || die 'Usage: unwatch --session SESSION'
            rm -f "$watches/$session"
        fi
        ;;
    serve) serve "$2" "$3" ;;
    *) die 'Usage: install | watch --session SESSION --thread THREAD | unwatch --session SESSION | uninstall | status' ;;
esac
