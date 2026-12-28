; The Windows installer: one file, for the person who runs it, without an administrator.
; tools/installer/build.sh makes it. Sharing asks for the administrator when it is
; first switched on, so who only views is never asked.
Unicode true
!include "FileFunc.nsh"
!include "LogicLib.nsh"
!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Laminar"

Name "Laminar"
OutFile "${OUT}"
Icon "${ICON}"
UninstallIcon "${ICON}"
RequestExecutionLevel user
SetCompressor /SOLID lzma
; Laminar's programs have much in common, and with the usual 8 MB each is packed as if it were the only one.
SetCompressorDictSize 64
ShowInstDetails nevershow
ShowUninstDetails nevershow
AutoCloseWindow true
BrandingText " "
Caption "Laminar"
UninstallCaption "Remove Laminar"
VIProductVersion "${VERSION}.0.0"
VIAddVersionKey "ProductName" "Laminar"
VIAddVersionKey "FileDescription" "Laminar"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" ""
; laminar-source, which tools/source.py reads.
VIAddVersionKey "ProductVersion" "${SOURCE}"

Page instfiles
UninstallText "This removes Laminar from this PC." " "
UninstallButtonText "Remove"
ManifestDPIAware true
UninstPage uninstConfirm
UninstPage instfiles

; Always this folder, whatever /D= says: what is in it gets replaced.
Function .onInit
  StrCpy $INSTDIR "$LOCALAPPDATA\Programs\Laminar"
FunctionEnd

; The 64-bit PowerShell: this is a 32-bit program, and a 32-bit one can't see where
; 64-bit programs run from. The folder goes over in the environment, as it has the
; person's name in it, and a name may have an apostrophe.
!macro PowerShell SCRIPT
  System::Call 'kernel32::SetEnvironmentVariable(t "LAMINAR_FOLDER", t "$INSTDIR\")'
  nsExec::ExecToStack `"$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "${SCRIPT}"`
  Pop $0
  Pop $1
!macroend
; Sharing's task, only if it starts the host from this folder. $R0 is "yes" then, and "off" if the person
; switched it off in Windows. Our own mark tells that from an installer that was cut off.
!macro TaskOff
  !insertmacro PowerShell "$$t = Get-ScheduledTask 'Laminar Share' -EA 0; \
    if ($$t -and $$t.Actions[0].Arguments.IndexOf($$env:LAMINAR_FOLDER + 'laminar-host.exe', [StringComparison]::OrdinalIgnoreCase) -ge 0) \
    { $$mark = 'HKCU:\Software\Laminar\Installer'; \
      if ($$t.State -eq 'Disabled' -and -not (Test-Path $$mark)) { [Console]::Write('off') } \
      else { New-Item -Force $$mark -Value on | Out-Null; $$t | Disable-ScheduledTask | Out-Null; [Console]::Write('yes') } }"
  StrCpy $R0 $1
!macroend
!macro TaskOn
  ${If} $R0 == "yes"
    !insertmacro PowerShell "Enable-ScheduledTask 'Laminar Share' | Start-ScheduledTask; Remove-Item 'HKCU:\Software\Laminar\Installer' -EA 0"
  ${EndIf}
!macroend
; Ends what runs from this folder, and only that. The guard puts the displays back first.
!macro Stop
  DetailPrint "Closing Laminar…"
  !insertmacro PowerShell "function ours { Get-Process Laminar,laminar-viewer,laminar-host,laminar-guard -EA 0 | \
    Where-Object { $$_.Path -and $$_.Path.StartsWith($$env:LAMINAR_FOLDER, [StringComparison]::OrdinalIgnoreCase) } }; \
    ours | Where-Object Name -ne laminar-guard | Stop-Process -Force; \
    for ($$i = 0; $$i -lt 200 -and (ours); $$i++) { Start-Sleep -Milliseconds 100 }"
!macroend

; Whether a host from this folder shares: "yes" once one has run for 10 seconds and listens.
; The task tries once a minute, so one that can't start is gone in between.
!macro HostRuns SECONDS UP FIRST
  !insertmacro PowerShell "$$i = 0; ${FIRST} for (; $$i -lt ${SECONDS}; $$i++) { \
    $$p = Get-Process laminar-host -EA 0 | Where-Object { $$_.Path -and $$_.Path.StartsWith($$env:LAMINAR_FOLDER, [StringComparison]::OrdinalIgnoreCase) }; \
    if ($$p -and ((Get-Date) - @($$p)[0].StartTime).TotalSeconds -ge ${UP} -and (Get-NetTCPConnection -State Listen -OwningProcess @($$p)[0].Id -EA 0)) { [Console]::Write('yes'); break }; Start-Sleep 1 }"
!macroend

; Until this version what the viewer keeps was in the program folder too: pairings, settings and logs.
; What is in its own folder already stays. $1 is "yes" only if each of them is there with the same content: a copy
; can be cut off, and an app that started without its settings makes new ones.
!define OWN "Get-ChildItem -LiteralPath $$old -File -Force | Where-Object { $$_.Name -match '^(app\.json|app\.log|logs-off|(ui|window|viewer)(-\w+)?\.(json|log)|.+\.dpapi|(session|frames)-.*|\d{16}.*)$$' } | ForEach-Object"
!macro KeepOwn
  !insertmacro PowerShell "$$old = $$env:LAMINAR_FOLDER.TrimEnd('\') + '.old'; $$to = Join-Path $$env:LOCALAPPDATA 'Laminar\Viewer'; $$ErrorActionPreference = 'Stop'; \
    ${OWN} { New-Item -Force -ItemType Directory $$to | Out-Null; $$file = Join-Path $$to $$_.Name; \
      if (-not (Test-Path -LiteralPath $$file)) { $$new = $$file + '.new'; Copy-Item -Force -LiteralPath $$_.FullName $$new; \
        $$f = [IO.File]::Open($$new, 'Open', 'ReadWrite'); $$f.Flush($$true); $$f.Close(); Move-Item -LiteralPath $$new $$file } }"
  !insertmacro PowerShell "$$old = $$env:LAMINAR_FOLDER.TrimEnd('\') + '.old'; $$to = Join-Path $$env:LOCALAPPDATA 'Laminar\Viewer'; $$ErrorActionPreference = 'Stop'; $$all = 'yes'; \
    ${OWN} { if ((Get-FileHash -LiteralPath $$_.FullName).Hash -ne (Get-FileHash -LiteralPath (Join-Path $$to $$_.Name)).Hash) { $$all = 'no' } }; [Console]::Write($$all)"
!macroend

; Beside it, as .kept1 and so on: a folder that isn't surely ours, or that somebody still needs.
!macro Aside FOLDER
  ${For} $2 1 9
    ${IfNot} ${FileExists} "$INSTDIR.kept$2\*.*"
      Rename "${FOLDER}" "$INSTDIR.kept$2"
      ${Break}
    ${EndIf}
  ${Next}
!macroend
; A folder of ours that nobody needs any more goes. One that has no Laminar in it isn't ours, and one whose
; settings couldn't be copied is needed.
!macro DropOld COPIED
  ${If} ${COPIED} == "yes"
  ${AndIf} ${FileExists} "$INSTDIR.old\Laminar.exe"
    RMDir /r "$INSTDIR.old"
  ${Else}
    !insertmacro Aside "$INSTDIR.old"
  ${EndIf}
!macroend
; The installer writes this file first into a new folder, and takes it out once everything in there is right.
!define HALF "Not finished.txt"
!macro DropBad
  ${If} ${FileExists} "$INSTDIR.bad\${HALF}"
    RMDir /r "$INSTDIR.bad"
  ${ElseIf} ${FileExists} "$INSTDIR.bad\*.*"
    !insertmacro Aside "$INSTDIR.bad"
  ${EndIf}
!macroend

; $R1 says how far it came, for GoBack. $R4 whether the old host ran.
Section
  StrCpy $R1 ""
  ; Also one that has only just started. With sharing on, one that is just starting again gets the minute its task may take.
  !insertmacro HostRuns 70 0 "$$t = Get-ScheduledTask 'Laminar Share' -EA 0; if (-not $$t -or $$t.State -eq 'Disabled' -or $$t.Actions[0].Arguments.IndexOf($$env:LAMINAR_FOLDER, [StringComparison]::OrdinalIgnoreCase) -lt 0) { $$i = 69 };"
  StrCpy $R4 $1
  ; TaskOff's mark from an installer that was cut off. Sharing was on before that one, so it has to run after this one.
  ReadRegStr $0 HKCU "Software\Laminar\Installer" ""
  ${If} $0 == "on"
    StrCpy $R4 "yes"
  ${EndIf}
  ; It unpacks beside itself first, so twice the size.
  ${GetRoot} "$LOCALAPPDATA" $0
  ${DriveSpace} "$0\" "/D=F /S=M" $0
  ${If} $0 < ${SPACE}
    MessageBox MB_ICONSTOP "Laminar needs ${SPACE} MB of free disk space to install, but only $0 MB is available. Nothing was changed. Free up some space and run the installer again." /SD IDOK
    SetErrorLevel 2
    Abort
  ${EndIf}
  SetDetailsPrint none
  SetOutPath "$TEMP"
  SetDetailsPrint both
  !insertmacro TaskOff
  !insertmacro Stop
  ; An update that was cut off left half a folder or none, and the only whole one beside it.
  StrCpy $R6 ""
  ${If} ${FileExists} "$INSTDIR\${HALF}"
  ${OrIfNot} ${FileExists} "$INSTDIR\Laminar.exe"
    StrCpy $R6 "half"
  ${EndIf}
  ${If} $R6 == "half"
  ${AndIf} ${FileExists} "$INSTDIR.old\Laminar.exe"
  ${AndIfNot} ${FileExists} "$INSTDIR\Remove Laminar.exe"
    Call PutBack
    ${If} $R1 == "stuck"
      SetErrorLevel 2
      Call GoBack
      Quit
    ${EndIf}
    StrCpy $R4 "yes" ; What ran last was the half one, so that says nothing.
  ${EndIf}
  ; Still there with a whole one beside it: what the viewer keeps couldn't be copied last time.
  ${If} ${FileExists} "$INSTDIR.old\*.*"
    !insertmacro KeepOwn
    !insertmacro DropOld $1
  ${EndIf}
  ${If} ${FileExists} "$INSTDIR\*.*"
    ; Windows refuses this while anything in there is in use, and then nothing has changed.
    ClearErrors
    Rename "$INSTDIR" "$INSTDIR.old"
    ${If} ${Errors}
      SetErrorLevel 2
      Call GoBack
      MessageBox MB_ICONSTOP "Couldn’t replace Laminar’s files. Restart this PC and run the installer again." /SD IDOK
      Quit
    ${EndIf}
  ${EndIf}
  StrCpy $R1 "moved"
  DetailPrint "Installing Laminar…"
  SetDetailsPrint none ; not the name of every file
  SetOutPath "$INSTDIR"
  FileOpen $0 "$INSTDIR\${HALF}" w
  FileClose $0
  AllowSkipFiles off
  File /r "${FILES}/*"
  ; Now, while there is a way back if the disk is full. It gets its name last.
  ClearErrors
  WriteUninstaller "$INSTDIR\Remove Laminar.new"
  ${If} ${Errors}
  ${OrIfNot} ${FileExists} "$INSTDIR\${HALF}"
    SetErrorLevel 2
    Call GoBack
    MessageBox MB_ICONSTOP "Couldn’t write Laminar’s files. Free up disk space and run the installer again." /SD IDOK
    Quit
  ${EndIf}
  ; A PC that has Microsoft's runtime keeps to its own, which is as new as its graphics driver needs.
  ${If} ${FileExists} "$WINDIR\Sysnative\msvcp140.dll"
  ${AndIf} ${FileExists} "$WINDIR\Sysnative\vcruntime140.dll"
  ${AndIf} ${FileExists} "$WINDIR\Sysnative\vcruntime140_1.dll"
    RMDir /r "$INSTDIR\runtime"
  ${EndIf}
  ; 0.10 came with the speech recognizer. Since then the host fetches it when dictation is turned on
  ; (core/live/src/model.rs), and who has it on already keeps the one from before.
  ${If} ${FileExists} "$LOCALAPPDATA\Laminar\Dictation\on"
  ${AndIf} ${FileExists} "$INSTDIR.old\speech-0.6.0\transcribe.dll"
  ${AndIfNot} ${FileExists} "$LOCALAPPDATA\Laminar\Dictation\speech-0.6.0\*.*"
    RMDir /r "$LOCALAPPDATA\Laminar\Dictation\moving"
    CreateDirectory "$LOCALAPPDATA\Laminar\Dictation\moving"
    ClearErrors
    CopyFiles /SILENT "$INSTDIR.old\speech-0.6.0" "$LOCALAPPDATA\Laminar\Dictation\moving"
    ${IfNot} ${Errors}
      Rename "$LOCALAPPDATA\Laminar\Dictation\moving\speech-0.6.0" "$LOCALAPPDATA\Laminar\Dictation\speech-0.6.0"
    ${EndIf}
    RMDir /r "$LOCALAPPDATA\Laminar\Dictation\moving"
  ${EndIf}
  !insertmacro TaskOn
  ; Whoever uses this PC from afar can't repair it, so a host that ran before has to run now.
  ${If} $R0 == "yes"
  ${AndIf} $R4 == "yes"
    DetailPrint "Starting sharing…"
    !insertmacro HostRuns 90 10 ""
    ${If} $1 != "yes"
      !insertmacro TaskOff
      !insertmacro Stop
      StrCpy $R0 "yes"
      StrCpy $R1 "refused"
      ; The app doesn't offer this one again by itself (WinSparkle's own "Skip this version").
      WriteRegStr HKCU "Software\Laminar\Updates" "SkipThisVersion" "${VERSION}"
      SetErrorLevel 4
      Call GoBack
      Quit
    ${EndIf}
  ${EndIf}
  ; Last of all: it says that this folder is whole and shares, and the viewer then keeps its files elsewhere.
  ClearErrors
  Rename "$INSTDIR\Remove Laminar.new" "$INSTDIR\Remove Laminar.exe"
  ${If} ${Errors}
    !insertmacro TaskOff
    !insertmacro Stop
    SetErrorLevel 2
    Call GoBack
    MessageBox MB_ICONSTOP "Couldn’t write Laminar’s files. Free up disk space and run the installer again." /SD IDOK
    Quit
  ${EndIf}
  Delete "$INSTDIR\${HALF}"
  CreateShortcut "$SMPROGRAMS\Laminar.lnk" "$INSTDIR\Laminar.exe"
  WriteRegStr HKCU "${KEY}" "DisplayName" "Laminar"
  WriteRegStr HKCU "${KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${KEY}" "DisplayIcon" "$INSTDIR\Laminar.exe"
  WriteRegStr HKCU "${KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${KEY}" "UninstallString" '"$INSTDIR\Remove Laminar.exe"'
  WriteRegStr HKCU "${KEY}" "QuietUninstallString" '"$INSTDIR\Remove Laminar.exe" /S'
  WriteRegDWORD HKCU "${KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "${KEY}" "EstimatedSize" $0
  ${If} ${FileExists} "$INSTDIR.old\*.*"
    !insertmacro KeepOwn
    ${If} $1 == "yes" ; Otherwise the next run tries once more.
      !insertmacro DropOld $1
    ${EndIf}
  ${EndIf}
  ${IfNot} ${Silent}
    Exec '"$INSTDIR\Laminar.exe"'
    ; After Windows' question about an unknown program the front is with the Downloads folder, not with this window,
    ; and Windows lets nobody take it then: Laminar's first window would open behind. Above all others for a moment
    ; is allowed, and leaves it on top. It needs some seconds to be there; 20 at most.
    ${For} $0 1 100
      Sleep 200
      FindWindow $1 "WinUIDesktopWin32WindowClass" "Laminar"
      System::Call "user32::IsWindowVisible(p r1) i .r2"
      ${If} $2 <> 0
        System::Call "user32::SetWindowPos(p r1, p -1, i 0, i 0, i 0, i 0, i 3)" ; above all, neither moved nor resized
        System::Call "user32::SetWindowPos(p r1, p -2, i 0, i 0, i 0, i 0, i 3)"
        System::Call "user32::SetForegroundWindow(p r1)"
        ${Break}
      ${EndIf}
    ${Next}
  ${EndIf}
SectionEnd

; The folder from before, .old, in place of the new one. $R1 is "stuck" if Windows still used a file there after 30 seconds.
Function PutBack
  SetOutPath "$TEMP"
  !insertmacro DropBad
  ; The first install on this PC: nothing to bring back, and half a Laminar is of no use.
  ${If} ${FileExists} "$INSTDIR\${HALF}"
  ${AndIfNot} ${FileExists} "$INSTDIR.old\*.*"
    RMDir /r "$INSTDIR"
  ${EndIf}
  StrCpy $R5 0
  ${DoWhile} ${FileExists} "$INSTDIR.old\*.*"
    ; Renamed, not deleted: with one file still in use half a folder would stay, and the old one couldn't come back.
    ${If} ${FileExists} "$INSTDIR\*.*"
      Rename "$INSTDIR" "$INSTDIR.bad"
    ${EndIf}
    ${IfNot} ${FileExists} "$INSTDIR\*.*"
      Rename "$INSTDIR.old" "$INSTDIR"
    ${EndIf}
    ${IfNot} ${FileExists} "$INSTDIR.old\*.*"
      ${Break}
    ${EndIf}
    ${If} $R5 >= 60
      StrCpy $R1 "stuck" ; The next run of an installer brings it back: this folder has no uninstaller.
      ${Break}
    ${EndIf}
    Sleep 500
    IntOp $R5 $R5 + 1
  ${Loop}
  !insertmacro DropBad
FunctionEnd

; Only for a file that can't be written: after that NSIS calls this once somebody presses Cancel, or by itself with /S.
; So the section never leaves with Abort after sharing was stopped.
Function .onInstFailed
  Call GoBack
FunctionEnd

; The Laminar from before comes back, and sharing with it.
Function GoBack
  ${If} $R1 == "moved"
  ${OrIf} $R1 == "refused"
    Call PutBack
  ${EndIf}
  !insertmacro TaskOn
  ${If} $R1 == "stuck"
    MessageBox MB_ICONSTOP "Couldn’t install the new version of Laminar or restore the previous one. Restart this PC and run the installer again." /SD IDOK
  ${ElseIf} $R1 == "refused"
  ${AndIfNot} ${Silent}
    MessageBox MB_ICONINFORMATION|MB_SETFOREGROUND "The new version of Laminar couldn’t share this PC, so the installer restored the previous version."
    Exec '"$INSTDIR\Laminar.exe"'
  ${EndIf}
  StrCpy $R0 "" ; done, also if it is called again
  StrCpy $R1 ""
FunctionEnd

Section "Uninstall"
  ; Only from its own folder, as everything in there goes.
  ${If} $INSTDIR != "$LOCALAPPDATA\Programs\Laminar"
    MessageBox MB_ICONSTOP "Laminar isn’t in its usual folder. Nothing was removed." /SD IDOK
    SetErrorLevel 2
    Abort
  ${EndIf}
  ; Without a window nobody can be asked for an administrator. The service for the lock
  ; screen would stay and go on answering the devices that were let in, with nothing here
  ; to remove them. So then nothing goes. An administrator can: "Laminar Setup.exe" remove.
  ${If} ${Silent}
  ${AndIf} ${FileExists} "$PROGRAMFILES64\Laminar\allowed.json"
    SetErrorLevel 3
    Abort
  ${EndIf}
  SetAutoClose true
  SetDetailsPrint none
  SetOutPath "$TEMP"
  SetDetailsPrint both
  !insertmacro TaskOff
  !insertmacro Stop
  SetDetailsPrint none
  !insertmacro DropBad
  ; There and back: it only shows whether anything in there is still in use.
  ${If} ${FileExists} "$INSTDIR.old\*.*"
    !insertmacro KeepOwn
    !insertmacro DropOld $1
  ${EndIf}
  ClearErrors
  Rename "$INSTDIR" "$INSTDIR.old"
  ${If} ${Errors}
    !insertmacro TaskOn
    MessageBox MB_ICONSTOP "Couldn’t remove Laminar’s files. Restart this PC and try removing Laminar again." /SD IDOK
    SetErrorLevel 2
    Abort
  ${EndIf}
  Rename "$INSTDIR.old" "$INSTDIR"
  ; Before Windows' own question: after that one this window is behind others.
  StrCpy $R2 ""
  MessageBox MB_YESNO|MB_DEFBUTTON2 "Also delete Laminar’s settings, session history, and paired devices?" /SD IDNO IDNO keep
    StrCpy $R2 "delete"
  keep:
  ; What sharing set up needs the administrator again. Without sharing nothing is asked.
  StrCpy $R3 ""
  ${If} ${FileExists} "$LOCALAPPDATA\Laminar\Share\share.json"
  ${OrIf} ${FileExists} "$PROGRAMFILES64\Laminar\laminar-allow.exe"
    StrCpy $R3 "set up"
  ${EndIf}
  ${If} $R3 != ""
  ${AndIfNot} ${Silent}
    again:
    ClearErrors
    ExecShellWait "runas" "$INSTDIR\Laminar Setup.exe" "--remove-setup" SW_HIDE
    IfErrors 0 asked
    MessageBox MB_RETRYCANCEL|MB_ICONINFORMATION|MB_SETFOREGROUND "Without administrator permission, Laminar’s firewall rule and drivers may stay on this PC. They do nothing without Laminar. Devices you allowed to use this PC when it’s locked may still be able to.$\r$\n$\r$\nChoose Retry to ask again, or Cancel to leave them there." IDRETRY again
    Goto left
    asked:
    ; Its list is the last to go, so while that is there the service may be too.
    ${If} ${FileExists} "$PROGRAMFILES64\Laminar\allowed.json"
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION|MB_SETFOREGROUND "Windows couldn’t remove everything. Devices you allowed to use this PC when it’s locked may still be able to.$\r$\n$\r$\nChoose Retry to try again, or Cancel to leave the rest there." IDRETRY again
    ${EndIf}
    left:
  ${EndIf}
  ${If} $R0 != ""
    !insertmacro PowerShell "Unregister-ScheduledTask 'Laminar Share' -Confirm:$$false; Remove-Item 'HKCU:\Software\Laminar\Installer' -EA 0"
  ${EndIf}
  ${If} $R2 == "delete"
    RMDir /r "$LOCALAPPDATA\Laminar"
    DeleteRegKey HKCU "Software\Laminar"
    ${For} $2 1 9
      ${If} ${FileExists} "$INSTDIR.kept$2\Laminar.exe"
        RMDir /r "$INSTDIR.kept$2"
      ${EndIf}
    ${Next}
  ${EndIf}
  RMDir /r "$INSTDIR"
  Delete "$SMPROGRAMS\Laminar.lnk"
  DeleteRegKey HKCU "${KEY}"
SectionEnd
