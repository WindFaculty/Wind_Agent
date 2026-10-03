Get-CimInstance Win32_Process -Filter "Name = 'cargo.exe'" | Select-Object ProcessId, ParentProcessId, CreationDate, CommandLine | Format-List
