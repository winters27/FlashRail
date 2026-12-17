; FlashRail's installer, built by `npm run installer` (scripts/build-installer.mjs), which passes:
;   VERSION       the version, 1.2.3
;   FILE_VERSION  the same with a fourth number, 1.2.3.0
;   STAGE         the folder holding every file the installed copy has
;   ART           the folder holding setup-<percent>.bmp, one per display scale
;   OUT           the setup program to write
;
; One small window and no choices: it installs for the person who ran it, without administrator
; rights, into a folder nothing else writes to, and opens FlashRail, whose own welcome asks the
; questions. `/S` installs without a window and starts FlashRail only if it was running. `/UPDATE`,
; which FlashRail itself runs it with, says it is updating.
;
; Every place the uninstaller clears outside that folder is named in
; `crates/flashrail-core/src/leavings.rs` too, and `npm run verify:source` holds the two together.

Unicode true
ManifestDPIAware true
ManifestSupportedOS Win10
RequestExecutionLevel user
SetCompressor /SOLID zlib
XPStyle on

!include LogicLib.nsh
!include WinMessages.nsh
!include WinVer.nsh
!include x64.nsh
!include FileFunc.nsh
!include nsDialogs.nsh

!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\FlashRail"
!define RUNNING_CLASS "app.winters.flashrail-sic"
!define GROUND "111113"
!define INK "F4F4F5"
!define QUIET "A1A1A6"
; The same colors as Windows' own calls take them: blue, green, red.
!define EDGE_REF 0x302D2D
!define BAR_REF 0xF5F4F4
!define TRACK_REF 0x302D2D
!define WIDTH 420
!define HEIGHT 280

Name "FlashRail"
Caption "FlashRail Setup"
UninstallCaption "Remove FlashRail"
SubCaption 3 " "
SubCaption 4 " "
UninstallSubCaption 1 " "
UninstallSubCaption 2 " "
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\FlashRail"
Icon "..\crates\flashrail-native\res\icons\icon.ico"
UninstallIcon "..\crates\flashrail-native\res\icons\icon.ico"
InstProgressFlags smooth
ShowInstDetails nevershow
ShowUninstDetails nevershow
AutoCloseWindow true
BrandingText " "
AllowSkipFiles off
FileErrorText "" "FlashRail could not write one of its files:$\r$\n$\r$\n$0$\r$\n$\r$\nAnother program may be using it. Close it and try again."

VIProductVersion "${FILE_VERSION}"
VIAddVersionKey "ProductName" "FlashRail"
VIAddVersionKey "FileDescription" "FlashRail Setup"
VIAddVersionKey "CompanyName" "Brandon Winters"
VIAddVersionKey "LegalCopyright" "Copyright (c) 2026 Brandon Winters"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"

Var Scale
Var TitleFont
Var TextFont
Var WasRunning
Var DeleteData
Var DataBox
Var Backdrop

Page instfiles "" ShowInstalling
UninstPage custom un.Ask
UninstPage instfiles "" un.ShowRemoving

; A length at 100 % as pixels on this display.
!macro Px OUT VALUE
  IntOp ${OUT} ${VALUE} * $Scale
  IntOp ${OUT} ${OUT} / 100
!macroend
!define Px "!insertmacro Px"

; Windows puts each new control under the ones before it, so the picture goes last of all.
!macro PictureBehind
  System::Call 'user32::SetWindowPos(p $Backdrop, p 1, i 0, i 0, i 0, i 0, i 0x13)'
!macroend

; What setup and the uninstaller share. NSIS keeps their functions apart by the `un.` prefix.
!macro Shared UN

; The window: no caption, Windows 11's own corners and shadow, centered on the main display.
Function ${UN}SetUpWindow
  System::Call 'user32::GetDpiForWindow(p $HWNDPARENT) i .r0'
  IntOp $Scale $0 * 100
  IntOp $Scale $Scale / 96

  System::Call 'user32::SetWindowLongW(p $HWNDPARENT, i -16, i 0x82080000)'
  System::Call 'dwmapi::DwmSetWindowAttribute(p $HWNDPARENT, i 20, *i 1, i 4)'
  System::Call 'dwmapi::DwmSetWindowAttribute(p $HWNDPARENT, i 33, *i 2, i 4)'
  System::Call 'dwmapi::DwmSetWindowAttribute(p $HWNDPARENT, i 34, *i ${EDGE_REF}, i 4)'
  System::Call 'uxtheme::#135(i 2)'
  SetCtlColors $HWNDPARENT "${INK}" "${GROUND}"

  ${Px} $1 ${WIDTH}
  ${Px} $2 ${HEIGHT}
  System::Call 'user32::GetSystemMetrics(i 0) i .r3'
  System::Call 'user32::GetSystemMetrics(i 1) i .r4'
  IntOp $3 $3 - $1
  IntOp $3 $3 / 2
  IntOp $4 $4 - $2
  IntOp $4 $4 / 2
  System::Call 'user32::SetWindowPos(p $HWNDPARENT, p 0, i r3, i r4, i r1, i r2, i 0x24)'

  ; The stock window's buttons and lines go; each page fills the window.
  StrCpy $5 0
  ${Do}
    FindWindow $5 "" "" $HWNDPARENT $5
    ${If} $5 = 0
      ${ExitDo}
    ${EndIf}
    ShowWindow $5 ${SW_HIDE}
  ${Loop}
  GetDlgItem $5 $HWNDPARENT 1018
  System::Call 'user32::SetWindowPos(p r5, p 0, i 0, i 0, i r1, i r2, i 0x14)'

  CreateFont $TitleFont "Segoe UI Variable Display" 15 600
  CreateFont $TextFont "Segoe UI Variable Text" 9 400
FunctionEnd

; A centered line of text. $R0: the page, $R3: the words, $R4: its top at 100 %, $R5: its height,
; $R6: its font.
Function ${UN}Line
  ${Px} $1 ${WIDTH}
  ${Px} $4 $R4
  ${Px} $5 $R5
  System::Call 'user32::CreateWindowExW(i 0, w "STATIC", w R3, i 0x54000001, i 0, i r4, i r1, i r5, p R0, p 0, p 0, p 0) p .r3'
  SendMessage $3 ${WM_SETFONT} $R6 1
  ; The colors are read as the script is compiled, so each is a constant of its own.
  ${If} $R6 = $TitleFont
    SetCtlColors $3 "${INK}" "${GROUND}"
  ${Else}
    SetCtlColors $3 "${QUIET}" "${GROUND}"
  ${EndIf}
FunctionEnd

; Fills the page $R0: the picture, the heading $R1 and the line $R2 under it.
Function ${UN}Dress
  SetCtlColors $R0 "${INK}" "${GROUND}"
  ${Px} $1 ${WIDTH}
  ${Px} $2 ${HEIGHT}
  System::Call 'user32::SetWindowPos(p R0, p 0, i 0, i 0, i r1, i r2, i 0x14)'

  InitPluginsDir
  ${If} $Scale <= 100
    File "/oname=$PLUGINSDIR\setup.bmp" "${ART}\setup-100.bmp"
  ${ElseIf} $Scale <= 125
    File "/oname=$PLUGINSDIR\setup.bmp" "${ART}\setup-125.bmp"
  ${ElseIf} $Scale <= 150
    File "/oname=$PLUGINSDIR\setup.bmp" "${ART}\setup-150.bmp"
  ${ElseIf} $Scale <= 175
    File "/oname=$PLUGINSDIR\setup.bmp" "${ART}\setup-175.bmp"
  ${ElseIf} $Scale <= 200
    File "/oname=$PLUGINSDIR\setup.bmp" "${ART}\setup-200.bmp"
  ${Else}
    File "/oname=$PLUGINSDIR\setup.bmp" "${ART}\setup-300.bmp"
  ${EndIf}
  System::Call 'user32::LoadImageW(p 0, w "$PLUGINSDIR\setup.bmp", i 0, i r1, i r2, i 0x10) p .r6'
  System::Call 'user32::CreateWindowExW(i 0, w "STATIC", w "", i 0x5400000E, i 0, i 0, i r1, i r2, p R0, p 0, p 0, p 0) p .s'
  Pop $Backdrop
  SendMessage $Backdrop ${STM_SETIMAGE} 0 $6

  StrCpy $R3 $R1
  StrCpy $R4 140
  StrCpy $R5 32
  StrCpy $R6 $TitleFont
  Call ${UN}Line
  StrCpy $R3 $R2
  StrCpy $R4 174
  StrCpy $R5 22
  StrCpy $R6 $TextFont
  Call ${UN}Line
  !insertmacro PictureBehind
FunctionEnd

; The progress page: the picture, the heading $R1, the line $R2 and one thin bar.
Function ${UN}DressProgress
  FindWindow $R0 "#32770" "" $HWNDPARENT
  StrCpy $5 0
  ${Do}
    FindWindow $5 "" "" $R0 $5
    ${If} $5 = 0
      ${ExitDo}
    ${EndIf}
    ShowWindow $5 ${SW_HIDE}
  ${Loop}
  Call ${UN}Dress

  GetDlgItem $3 $R0 1004
  System::Call 'uxtheme::SetWindowTheme(p r3, w " ", w " ")'
  System::Call 'user32::GetWindowLongW(p r3, i -16) i .r4'
  IntOp $4 $4 & 0xFF7FFFFF
  System::Call 'user32::SetWindowLongW(p r3, i -16, i r4)'
  System::Call 'user32::SetWindowLongW(p r3, i -20, i 0)'
  SendMessage $3 0x409 0 ${BAR_REF}
  SendMessage $3 0x2001 0 ${TRACK_REF}
  ${Px} $4 110
  ${Px} $5 220
  ${Px} $6 200
  ${Px} $7 3
  System::Call 'user32::SetWindowPos(p r3, p 0, i r4, i r5, i r6, i r7, i 0x60)'
FunctionEnd

; Asks a running FlashRail, whichever copy it is, to close, and waits until it has.
Function ${UN}CloseRunning
  FindWindow $WasRunning "${RUNNING_CLASS}"
  ${If} $WasRunning <> 0
    InitPluginsDir
    SetOutPath "$PLUGINSDIR\close"
    File "${STAGE}\flashrail.exe"
    File "${STAGE}\vcruntime140.dll"
    ExecWait '"$PLUGINSDIR\close\flashrail.exe" --quit'
    SetOutPath "$TEMP"
  ${EndIf}
FunctionEnd

; Removes the file $R0. One that a program still runs (an AI tool's connection to FlashRail
; outlives its window) cannot be deleted but can be moved, so it goes to the temporary folder.
Function ${UN}ClearFile
  ${If} ${FileExists} "$R0"
    ClearErrors
    Delete "$R0"
    ${If} ${Errors}
      GetTempFileName $1
      Delete "$1"
      ClearErrors
      Rename "$R0" "$1"
    ${EndIf}
  ${EndIf}
FunctionEnd

; Removes the programs an earlier install put here.
Function ${UN}ClearPrograms
  StrCpy $R0 "$INSTDIR\flashrail.exe"
  Call ${UN}ClearFile
  StrCpy $R0 "$INSTDIR\flashrail-app.exe"
  Call ${UN}ClearFile
  StrCpy $R0 "$INSTDIR\flashrail-dictation.exe"
  Call ${UN}ClearFile
  StrCpy $R0 "$INSTDIR\vcruntime140.dll"
  Call ${UN}ClearFile
  StrCpy $R0 "$INSTDIR\vcruntime140_1.dll"
  Call ${UN}ClearFile
  StrCpy $R0 "$INSTDIR\msvcp140.dll"
  Call ${UN}ClearFile
  StrCpy $R0 "$INSTDIR\msvcp140_1.dll"
  Call ${UN}ClearFile
  StrCpy $R0 "$INSTDIR\node\node.exe"
  Call ${UN}ClearFile
  StrCpy $R0 "$INSTDIR\esbuild\esbuild.exe"
  Call ${UN}ClearFile
  RMDir /r "$INSTDIR"
FunctionEnd

!macroend

!insertmacro Shared ""
!insertmacro Shared "un."

Function .onInit
  ; Always the same folder, whatever the command line asked for: removing FlashRail clears it whole.
  StrCpy $INSTDIR "$LOCALAPPDATA\Programs\FlashRail"
  ${IfNot} ${RunningX64}
  ${OrIfNot} ${AtLeastBuild} 22000
    MessageBox MB_OK|MB_ICONINFORMATION "FlashRail needs Windows 11." /SD IDOK
    SetErrorLevel 2
    Quit
  ${EndIf}

  System::Call 'kernel32::CreateMutexW(p 0, i 0, w "FlashRailSetup") p .r1 ?e'
  Pop $0
  ${If} $0 = 183
    SetErrorLevel 3
    Quit
  ${EndIf}
FunctionEnd

Function .onGUIInit
  Call SetUpWindow
FunctionEnd

Function ShowInstalling
  StrCpy $R1 "FlashRail"
  StrCpy $R2 "Installing"
  ClearErrors
  ${GetOptions} $CMDLINE "/UPDATE" $0
  ${IfNot} ${Errors}
    StrCpy $R2 "Updating"
  ${EndIf}
  Call DressProgress
FunctionEnd

Function .onInstFailed
  MessageBox MB_OK|MB_ICONEXCLAMATION "FlashRail could not be installed. Check that there is room on the disk, then run setup again." /SD IDOK
  SetErrorLevel 4
  Quit
FunctionEnd

Section
  Call CloseRunning
  Call ClearPrograms

  SetOutPath "$INSTDIR"
  File /r "${STAGE}\*.*"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateShortcut "$SMPROGRAMS\FlashRail.lnk" "$INSTDIR\flashrail.exe" "" "" "" "" "" "Open apps, find files and run commands"

  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "FlashRail"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\flashrail-app.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "Brandon Winters"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "https://github.com/winters27/FlashRail"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $0
SectionEnd

; Started from the person's own folder: a program started from $INSTDIR would hold it open past an
; uninstall. When setup was run as administrator the shell starts it, so FlashRail is not; only
; then, because the shell leaves a process of its own behind.
Function .onInstSuccess
  SetOutPath "$PROFILE"
  ${IfNot} ${Silent}
  ${OrIf} $WasRunning <> 0
    UserInfo::GetAccountType
    Pop $0
    ${If} $0 == "Admin"
      Exec '"$WINDIR\explorer.exe" "$INSTDIR\flashrail.exe"'
    ${Else}
      Exec '"$INSTDIR\flashrail.exe"'
    ${EndIf}
  ${EndIf}
FunctionEnd

Function un.onInit
  StrCpy $INSTDIR "$LOCALAPPDATA\Programs\FlashRail"
  StrCpy $DeleteData 0
FunctionEnd

Function un.onGUIInit
  Call un.SetUpWindow
FunctionEnd

; Asked once, before anything is removed. The box starts clear, so a hurried answer keeps
; everything; `/S` keeps everything too.
Function un.Ask
  nsDialogs::Create 1018
  Pop $R0
  StrCpy $R1 "Remove FlashRail?"
  StrCpy $R2 "Your settings are kept in case you come back."
  Call un.Dress

  ${Px} $1 110
  ${Px} $2 202
  ${Px} $3 220
  ${Px} $4 20
  ${NSD_CreateCheckbox} $1 $2 $3 $4 "Delete my settings and history too"
  Pop $DataBox
  SendMessage $DataBox ${WM_SETFONT} $TextFont 1
  System::Call 'uxtheme::SetWindowTheme(p $DataBox, w "DarkMode_Explorer", p 0)'
  SetCtlColors $DataBox "${INK}" "${GROUND}"

  ${Px} $1 106
  ${Px} $2 236
  ${Px} $3 100
  ${Px} $4 28
  ${NSD_CreateButton} $1 $2 $3 $4 "Cancel"
  Pop $5
  SetCtlColors $5 "${INK}" "${GROUND}"
  ${NSD_OnClick} $5 un.Cancel
  SendMessage $5 ${WM_SETFONT} $TextFont 1
  System::Call 'uxtheme::SetWindowTheme(p r5, w "DarkMode_Explorer", p 0)'
  ${Px} $1 214
  ${NSD_CreateButton} $1 $2 $3 $4 "Remove"
  Pop $6
  SetCtlColors $6 "${INK}" "${GROUND}"
  ${NSD_OnClick} $6 un.Remove
  SendMessage $6 ${WM_SETFONT} $TextFont 1
  System::Call 'uxtheme::SetWindowTheme(p r6, w "DarkMode_Explorer", p 0)'

  !insertmacro PictureBehind
  ${NSD_SetFocus} $5
  nsDialogs::Show
FunctionEnd

Function un.Cancel
  Pop $0
  SendMessage $HWNDPARENT ${WM_CLOSE} 0 0
FunctionEnd

Function un.Remove
  Pop $0
  ${NSD_GetState} $DataBox $DeleteData
  SendMessage $HWNDPARENT 0x408 1 0
FunctionEnd

Function un.ShowRemoving
  StrCpy $R1 "FlashRail"
  StrCpy $R2 "Removing"
  Call un.DressProgress
FunctionEnd

Section "Uninstall"
  Call un.CloseRunning

  ; What starts FlashRail at sign-in, and Task Manager's note of whether it may.
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Flashrail"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "Flashrail"

  ; The automations and reminders Windows holds for FlashRail, under Task Scheduler\Flashrail.
  ; They would go on trying to start a program that is gone.
  nsExec::Exec `"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "Get-ScheduledTask -TaskPath '\Flashrail\*' -ErrorAction SilentlyContinue | Unregister-ScheduledTask -Confirm:$$false; $$s = New-Object -ComObject Schedule.Service; $$s.Connect(); $$s.GetFolder('\').DeleteFolder('Flashrail', 0)"`
  Pop $0

  Delete "$SMPROGRAMS\FlashRail.lnk"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  RMDir /r "$LOCALAPPDATA\app.winters.flashrail"

  ${If} $DeleteData = 1
    RMDir /r "$APPDATA\app.winters.flashrail"
    RMDir /r "$LOCALAPPDATA\FlashRail"
  ${EndIf}

  Call un.ClearPrograms
SectionEnd
