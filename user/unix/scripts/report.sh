#!/usr/bin/env bash
# A report from the log of a web server: awk, sort, uniq, join and functions together, as in daily work.
set -euo pipefail

usage() { echo "usage: report [-n lines] file" >&2; exit 64; }

# Writes 4,000 lines of a log. The numbers come from a small generator, so every run gives the same.
make_log() {
    awk 'function next_number(n) { seed = (seed * 1103515245 + 12345) % 2147483648; return int(seed / 65536) % n }
    BEGIN {
        seed = 2026
        np = split("/ /index.html /about /news /news/1 /news/2 /img/logo.png /style.css /search /admin", pages, " ")
        nc = split("200 200 200 200 200 200 200 304 404 500", codes, " ")
        for (i = 0; i < 4000; i++) {
            t = 1766793600 + i * 21 + next_number(20)
            page = pages[next_number(np) + 1]; code = page == "/admin" ? 403 : codes[next_number(nc) + 1]
            printf "10.0.%d.%d - - [%s] \"%s %s HTTP/1.1\" %d %d\n", next_number(3), next_number(12), strftime("%d/%b/%Y:%H:%M:%S +0000", t, 1), next_number(9) ? "GET" : "POST", page, code, code == 304 ? 0 : 200 + next_number(9000)
        }
    }'
}

heading() { printf '\n%s\n%s\n' "$1" "${1//?/-}"; }
bar() { local n=$(( $1 * 40 / $2 )); printf '%*s' "$n" '' | tr ' ' '#'; }

report() {
    local lines=5 o OPTIND=1
    while getopts n: o 2>/dev/null; do case $o in n) lines=$OPTARG ;; *) usage ;; esac; done
    shift $((OPTIND - 1)); (( $# == 1 )) || usage
    local log=$1 work; work=$(mktemp -d ./work.XXXXXX); trap "rm -r '$work'; echo '(cleaned up)'" EXIT
    [[ -r $log ]] || { echo "cannot read the log" >&2; return 66; }

    tr -d '["]' < "$log" | awk '{ split($4, t, ":"); print $1, t[1], t[2], $6, $7, $9, $10 }' > "$work/fields"
    echo "Report on $(wc -l < "$log") requests from $(cut -d' ' -f1 "$work/fields" | sort -u | wc -l) addresses"

    heading "Pages"
    awk '{ n[$5]++; b[$5] += $7 } END { for (p in n) print n[p], b[p], p }' "$work/fields" | sort -k1,1nr -k3 | head -n "$lines" |
        while read -r n bytes page; do printf '%-14s %5d %7s\n' "$page" "$n" "$(numfmt --to=iec "$bytes")"; done

    heading "Codes"
    printf '%s\n' '200 fine' '304 unchanged' '403 forbidden' '404 not found' '500 broken' > "$work/names"
    cut -d' ' -f6 "$work/fields" | sort | uniq -c | awk '{ print $2, $1 }' | join - "$work/names" |
        while read -r code n name; do printf '%s %-10s %5d  %4.1f %%\n' "$code" "$name" "$n" "$(awk -v n="$n" 'BEGIN { print n / 40 }')"; done

    heading "Hours"
    local -A hours=(); local h n max=0
    while read -r n h; do hours[$h]=$n; if (( n > max )); then max=$n; fi; done < <(cut -d' ' -f3 "$work/fields" | sort | uniq -c)
    for h in {00..23}; do printf '%s %4d %s\n' "$h" "${hours[$h]:-0}" "$(bar "${hours[$h]:-0}" "$max")"; done

    heading "Addresses with most errors"
    awk '$6 >= 400 { print $1 }' "$work/fields" | sort | uniq -c | sort -k1,1nr -k2V | sed -n "1,${lines}s/^ *//p"

    heading "Days"
    cut -d' ' -f2 "$work/fields" | sort | uniq -c | sed -E 's|^ *([0-9]+) (..)/(...)/(....)$|\4 \3 \2: \1|'
}

make_log > access.log
cksum access.log
( report access.log )
( report -n 2 access.log ) | sed -n 1,7p
code=0; ( report missing.log ) || code=$?; echo "without a log: $code"
code=0; ( report ) || code=$?; echo "without a name: $code"
ls
