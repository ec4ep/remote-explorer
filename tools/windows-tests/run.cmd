@echo off
rem Chay cac test cua lop thao tac file tren Windows. Chi dung thu muc tam trong %TEMP%.
cd /d "%~dp0"
set OUT=ket-qua-windows-tests.txt
echo cpfs Windows tests > %OUT%
ver >> %OUT%
for %%t in (*.exe) do (
  echo. >> %OUT%
  echo == %%t >> %OUT%
  "%%t" --test-threads=1 --nocapture >> %OUT% 2>&1
  echo exit=%errorlevel% >> %OUT%
)
echo.
echo Xong. Gui lai file %OUT% cho agent.
type %OUT% | findstr /C:"test result" /C:"FAILED" /C:"panicked"
pause
