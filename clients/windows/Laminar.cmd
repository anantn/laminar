@echo off
cd /d "%~dp0"
start "" "%~dp0laminar-viewer.exe" --computer %*
