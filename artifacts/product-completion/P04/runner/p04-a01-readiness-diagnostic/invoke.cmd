@echo off
cd /d "D:\code_ca_nhan\WindAgent"
cmd /c cargo test -p wind-desktop-app --test p04_desktop_alpha p04_a01_onboarding_probes_the_machine_and_writes_a_credential_reference -- --exact --nocapture > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P04\runner\p04-a01-readiness-diagnostic\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P04\runner\p04-a01-readiness-diagnostic\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P04\runner\p04-a01-readiness-diagnostic\exitcode.txt"
exit /b %RC%