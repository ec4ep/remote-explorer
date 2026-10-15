@echo off
rem Runs run.ps1 without changing the machine Execution Policy: Bypass applies to this run only.
if not exist "%~dp0run.ps1" (
  echo Hay giai nen file zip ra mot thu muc truoc, roi chay run.cmd trong thu muc do.
  pause
  exit /b 1
)
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0run.ps1"
if errorlevel 1 pause
