@echo off
cd /d "D:\code_ca_nhan\WindAgent"
cmd /c cargo test -p wind-desktop-app --test p04_desktop_alpha p04_a02_live_model_fixes_the_bug_through_the_app_core -- --exact --ignored --nocapture > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P04\runner\p04-a02-live-candidate\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P04\runner\p04-a02-live-candidate\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P04\runner\p04-a02-live-candidate\exitcode.txt"
exit /b %RC%