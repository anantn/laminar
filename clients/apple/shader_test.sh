#!/bin/bash
# The viewer's shader, drawn without a window: a film kept on the graphics chip
# under exact pixels has to look like one that was copied out.
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p target
xcrun swiftc -O -swift-version 5 clients/apple/shader_test.swift -o target/shader-test
target/shader-test clients/apple/Surface.swift
