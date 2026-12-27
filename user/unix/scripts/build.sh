#!/usr/bin/env bash
# A build script: it makes a small site from templates with several programs at a time, skips what is new enough, and packs a release.
set -euo pipefail
shopt -s nullglob

log() { printf '[%s] %s\n' "$1" "${*:2}"; }
die() { log error "$@" >&2; exit 1; }
need() { local t; for t; do command -v "$t" > /dev/null || die "$t is missing"; done; }
newer() { [[ ! -e $1 ]] && return 0; local f; for f in "${@:2}"; do [[ $f -nt $1 ]] && return 0; done; return 1; }

# Fills @name@ in a template with the values that stand at the top of the page.
render() {
    local page=$1 out=$2 line key text= body=
    local -A meta=([title]="No title" [author]=nobody)
    while IFS= read -r line; do
        if [[ -z $body && $line =~ ^([a-z]+):\ *(.*)$ ]]; then meta[${BASH_REMATCH[1]}]=${BASH_REMATCH[2]}; else body+=$line$'\n'; fi
    done < "$page"
    [[ -n ${body//[[:space:]]/} ]] || return 3
    body=$(sed -E -e '/^$/d' -e 's|^# (.*)|<h1>\1</h1>|;t' -e 's|\*([^*]+)\*|<b>\1</b>|g' -e 's|.*|<p>&</p>|' <<< "$body")
    text=$(< template.html)
    for key in "${!meta[@]}"; do text=${text//"@$key@"/"${meta[$key]}"}; done
    printf '%s\n' "${text//@body@/"$body"}" > "$out.tmp"; mv "$out.tmp" "$out"
}

build() {
    local page name out jobs=0 failed=0 made=()
    mkdir -p dist
    for page in pages/*.md; do
        name=${page##*/}; out=dist/${name%.md}.html
        if ! newer "$out" "$page" template.html; then log skip "$name"; continue; fi
        render "$page" "$out" & made+=("$!:$name")
        (( ++jobs % 3 )) || sleep 0.01
    done
    for page in "${made[@]}"; do
        if wait "${page%%:*}"; then log made "${page#*:}"; else log failed "${page#*:} with $?"; failed=$((failed + 1)); fi
    done
    (( failed == 0 ))
}

release() {
    local version=$1 name=site-$1
    mkdir "$name"; cp dist/*.html "$name"; ( cd "$name" && sha256sum -- *.html > SUMS )
    printf '%s\n' "$version" > "$name/VERSION"
    tar czf "$name.tar.gz" "$name"; rm -r "$name"
    mkdir unpacked; tar xzf "$name.tar.gz" -C unpacked
    ( cd "unpacked/$name" && sha256sum -c --quiet SUMS ) && log release "$version is good, $(find unpacked -type f | wc -l) files"
}

need sed tar gzip sha256sum find
mkdir pages
cat > template.html <<'END'
<html><title>@title@</title>
<body>@body@
<i>@author@</i></body></html>
END
cat > pages/index.md <<'END'
title: Welcome
author: Ada & Bob

# Hello
This is *bold* and *so is this*.
END
printf 'title: Notes\n\n# Notes\n%s\n' "Paths like a/b & c\\d stay." > pages/notes.md
for i in 1 2 3 4 5 6; do printf 'title: Part %d\nauthor: robot\n\n# Part %d\n%s\n' "$i" "$i" "$(seq -s' ' "$i")" > "pages/part$i.md"; done

touch -d 2020-01-01 pages/*.md template.html
log step "first build"; build; cat dist/index.html dist/notes.html
log step "second build"; build | sort | uniq -c -w6 | sed 's/^ *//' | cut -d' ' -f1,2
log step "one page changed"; touch -d 2020-01-01 dist/*; echo "One more line." >> pages/part3.md
build | grep -v skip; grep -c '<p>' dist/part3.html
log step "the template changed"; touch -d 2020-01-01 dist/* pages/*; sed -i 's/<i>/<i>by /' template.html
build | wc -l; grep -h '<i>' dist/index.html dist/part1.html
log step "a page without text"; echo "title: Empty" > pages/bad.md; touch -d 2030-01-01 dist/*
if build | grep -v skip; then log result good; else log result "the build failed"; fi; rm pages/bad.md
log step release; release 1.0; cat dist/*.html | cksum; ls
( need sed no-such-tool ) 2>&1 || log result "code $?"
