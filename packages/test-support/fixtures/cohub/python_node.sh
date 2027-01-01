#!/bin/sh
if [ "$#" -eq 1 ] && [ "$1" = "--version" ]; then
    printf 'v24.0.0\n'
    exit 0
fi
exec /usr/bin/python3 "$@"
