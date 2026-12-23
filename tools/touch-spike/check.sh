#!/usr/bin/env bash
# Checks both copies of the touch rules against the same cases.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p .build
swiftc -o .build/check apple/Detector.swift check/main.swift
.build/check
java android/src/main/java/oyna/abugeek/touchspike/Detector.java
python3 analyze.py --selftest
