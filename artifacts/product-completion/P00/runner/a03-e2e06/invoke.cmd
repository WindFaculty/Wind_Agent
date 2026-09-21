@echo off
cd /d "D:\code_ca_nhan\WindAgent-p00-candidate"
cargo test -p wind-runtime --test g04_e2e e2e_06_cancel_terminates_a_running_process -- --nocapture --test-threads=1 > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a03-e2e06\stdout.log" 2> "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a03-e2e06\stderr.log"
set RC=%ERRORLEVEL%
echo %RC% > "D:\code_ca_nhan\WindAgent\artifacts\product-completion\P00\runner\a03-e2e06\exitcode.txt"
exit /b %RC%