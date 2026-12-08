#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

app_id=io.github.sakarlsson.NestAndCut
prefix=${PREFIX:-"$HOME/.local"}
data_dir=${XDG_DATA_HOME:-"$HOME/.local/share"}
if [[ $prefix != /* || $data_dir != /* ]]; then
    printf 'PREFIX and XDG_DATA_HOME must be absolute paths.\n' >&2
    exit 1
fi

cargo install --path . --locked --bin nest-n-cut --root "$prefix" --no-track --force

# Escape the executable for both Exec argument quoting and desktop-file values.
exec_path=$prefix/bin/nest-n-cut
exec_path=${exec_path//\\/\\\\}
exec_path=${exec_path//\"/\\\"}
exec_path=${exec_path//\$/\\\$}
exec_path=${exec_path//\`/\\\`}
exec_path=${exec_path//%/%%}
exec_path=${exec_path//\\/\\\\}

# Use the installed PNG directly so the launcher also works with a stale icon-theme cache.
icon_path=$data_dir/icons/hicolor/256x256/apps/$app_id.png
icon_value=${icon_path//\\/\\\\}
launcher=$(mktemp)
trap 'rm -f -- "$launcher"' EXIT
while IFS= read -r line; do
    case $line in
        Exec=*) printf 'Exec=/usr/bin/env -- "%s"\n' "$exec_path" ;;
        Icon=*) printf 'Icon=%s\n' "$icon_value" ;;
        *) printf '%s\n' "$line" ;;
    esac
done < "assets/$app_id.desktop" > "$launcher"

install -Dm644 -- "assets/$app_id.png" "$icon_path"
install -Dm644 -- "$launcher" "$data_dir/applications/$app_id.desktop"
printf 'Open Nest & Cut from GNOME Activities.\n'
