#!/bin/sh
# Compile a word list into a LeanType swipe dictionary. Uses leantype-dictc if built, else the Python compiler (works in Termux).
# usage: compile-dict.sh WORDS.tsv [BIGRAMS.tsv] OUT.lgd
set -e
here=$(dirname "$0")
words=$1; out=$2; big=""
if [ $# -eq 3 ]; then big=$2; out=$3; fi
bin="$here/../../leantype-glide/target/release/leantype-dictc"
if [ -x "$bin" ]; then
  "$bin" --words "$words" ${big:+--bigrams "$big"} --out "$out"
else
  python3 "$here/lgd.py" --words "$words" ${big:+--bigrams "$big"} --out "$out" --check
fi
