param(
    [string]$Name = 'WindAgent.Sandbox',
    [switch]$CleanTestProfile
)

$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class AppContainerNative {
  [DllImport("userenv.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
  public static extern int DeriveAppContainerSidFromAppContainerName(string name, out IntPtr sid);
  [DllImport("userenv.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
  public static extern int CreateAppContainerProfile(string name, string display, string description, IntPtr capabilities, uint count, out IntPtr sid);
  [DllImport("userenv.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
  public static extern int GetAppContainerFolderPath(string sid, out IntPtr path);
  [DllImport("userenv.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
  public static extern int DeleteAppContainerProfile(string name);
  [DllImport("advapi32.dll", ExactSpelling=true)]
  public static extern IntPtr FreeSid(IntPtr sid);
  [DllImport("ole32.dll", ExactSpelling=true)]
  public static extern void CoTaskMemFree(IntPtr ptr);
}
'@

if ($Name.Length -gt 64 -or $Name -cnotmatch '^[-_. A-Za-z0-9]+$') {
    throw 'Profile name does not meet the documented Windows limits.'
}
$display = $Name
$description = $Name
$sid = [IntPtr]::Zero
$createdSid = [IntPtr]::Zero
$folder = [IntPtr]::Zero
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
$localAppData = [Environment]::GetFolderPath('LocalApplicationData')
$profileKeyPath = 'SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\' + $identity.User.Value
$profileKey = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey($profileKeyPath)
$registeredProfilePath = if ($profileKey) { $profileKey.GetValue('ProfileImagePath') } else { $null }
if ($profileKey) { $profileKey.Close() }
$userHive = [Microsoft.Win32.Registry]::Users.OpenSubKey($identity.User.Value)
$userHiveLoaded = $null -ne $userHive
if ($userHive) { $userHive.Close() }
$record = [ordered]@{
    profile_name = $Name
    display_name = $display
    description = $description
    capability_count = 0
    parameter_limits_valid = $true
    user_sid = $identity.User.Value
    token_impersonation_level = $identity.ImpersonationLevel.ToString()
    token_elevated_role = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    localappdata = $localAppData
    userprofile_environment = $env:USERPROFILE
    registered_profile_path = $registeredProfilePath
    user_hive_loaded = $userHiveLoaded
    localappdata_exists = [IO.Directory]::Exists($localAppData)
    packages_exists = [IO.Directory]::Exists([IO.Path]::Combine($localAppData, 'Packages'))
}
try {
    $derive = [AppContainerNative]::DeriveAppContainerSidFromAppContainerName($Name, [ref]$sid)
    $record.derive_hr = ('0x{0:X8}' -f $derive)
    if ($derive -ne 0 -or $sid -eq [IntPtr]::Zero) { throw 'SID derivation failed' }
    $sidText = [Security.Principal.SecurityIdentifier]::new($sid).Value
    $record.appcontainer_sid = $sidText
    $before = [AppContainerNative]::GetAppContainerFolderPath($sidText, [ref]$folder)
    $record.folder_before_hr = ('0x{0:X8}' -f $before)
    if ($folder -ne [IntPtr]::Zero) {
        $record.folder_before_path = [Runtime.InteropServices.Marshal]::PtrToStringUni($folder)
        [AppContainerNative]::CoTaskMemFree($folder)
        $folder = [IntPtr]::Zero
    }
    $create = [AppContainerNative]::CreateAppContainerProfile($Name, $display, $description, [IntPtr]::Zero, 0, [ref]$createdSid)
    $record.create_hr = ('0x{0:X8}' -f $create)
    $after = [AppContainerNative]::GetAppContainerFolderPath($sidText, [ref]$folder)
    $record.folder_after_hr = ('0x{0:X8}' -f $after)
    if ($folder -ne [IntPtr]::Zero) {
        $record.folder_after_path = [Runtime.InteropServices.Marshal]::PtrToStringUni($folder)
        [AppContainerNative]::CoTaskMemFree($folder)
        $folder = [IntPtr]::Zero
    }
    if ($CleanTestProfile) {
        if ($Name -cnotmatch '^WindAgent[.]Sandbox[.]Diagnostic[.]') { throw 'Cleanup is restricted to diagnostic profiles' }
        if ($create -eq 0) {
            $deleted = [AppContainerNative]::DeleteAppContainerProfile($Name)
            $record.delete_test_profile_hr = ('0x{0:X8}' -f $deleted)
        }
    }
}
finally {
    if ($folder -ne [IntPtr]::Zero) { [AppContainerNative]::CoTaskMemFree($folder) }
    if ($sid -ne [IntPtr]::Zero) { [void][AppContainerNative]::FreeSid($sid) }
    if ($createdSid -ne [IntPtr]::Zero) { [void][AppContainerNative]::FreeSid($createdSid) }
}
$record | ConvertTo-Json -Depth 3

