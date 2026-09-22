@echo off
cd /d "D:\code_ca_nhan\WindAgent"
cmd /c cargo test -p wind-desktop-app --test p04_desktop_alpha p04_a03_renderer_death_keeps_the_task_and_reopen_does_not_duplicate_it -- --exact --nocapture > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P04\runner\p04-a03-readiness-diagnostic\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P04\runner\p04-a03-readiness-diagnostic\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P04\runner\p04-a03-readiness-diagnostic\exitcode.txt"
exit /b %RC%