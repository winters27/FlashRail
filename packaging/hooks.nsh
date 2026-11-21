; What the uninstaller takes with it.
;
; Tauri's NSIS template removes the install directory and the shortcuts and
; nothing else, so without this an uninstalled Flashrail leaves behind the registry
; entry that starts it at sign-in and every megabyte it ever wrote. The first
; is the one somebody notices: Windows keeps trying to start a program that is
; gone, and the only sign is a slower sign-in.
;
; Every path here is also named in `crates/flashrail-core/src/leavings.rs`, and
; `verify:source` refuses a build where the two disagree. This file and that
; list are one fact written twice, which is the shape that has gone stale four
; times in this codebase; the rule is what stops it going stale a fifth.

!macro NSIS_HOOK_POSTINSTALL
  ; The firewall rule that lets extensions hear the network.
  ;
  ; Windows Firewall rules are per program, and the program that listens on
  ; an extension's behalf is the Node runtime Flashrail ships at $INSTDIR\node.
  ; One inbound rule for that one file, on private and domain networks only,
  ; never public. The host refuses a listening socket to any extension that
  ; was not granted the network, so this opens nothing the person did not
  ; grant. Best effort: an installer running without elevation cannot add a
  ; rule and must not fail over it, so the result is read and discarded, and
  ; Flashrail asks again, with the reason on screen, the first time an extension
  ; needs it.
  ;
  ; Named in `crates/flashrail-core/src/leavings.rs` as "Windows Firewall\Flashrail extension runtime";
  ; the rule name is the last part.
  nsExec::ExecToLog '"$SYSDIR\netsh.exe" advfirewall firewall delete rule name="Flashrail extension runtime"'
  Pop $0
  nsExec::ExecToLog '"$SYSDIR\netsh.exe" advfirewall firewall add rule name="Flashrail extension runtime" dir=in action=allow program="$INSTDIR\node\node.exe" enable=yes profile=private,domain'
  Pop $0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; The firewall rule above, for a program that is about to be gone. Not the
  ; person's data, so never subject to the question below.
  nsExec::ExecToLog '"$SYSDIR\netsh.exe" advfirewall firewall delete rule name="Flashrail extension runtime"'
  Pop $0

  ; Whether the person wants to keep their settings. Asked before anything is
  ; removed, so a No leaves the machine as it was rather than half cleaned.
  Var /GLOBAL FlashrailKeepData
  StrCpy $FlashrailKeepData "1"

  ; A silent uninstall keeps everything. It is run by deployment tooling and
  ; by an upgrade, and neither of those is somebody deciding to throw their
  ; snippets away.
  ${IfNot} ${Silent}
    MessageBox MB_YESNO|MB_ICONQUESTION \
      "Also delete your Flashrail settings, clipboard history, snippets, quicklinks and installed extensions?$\n$\nChoose No to keep them for when you install Flashrail again." \
      /SD IDNO IDYES flashrail_take_data IDNO flashrail_keep_data
    flashrail_take_data:
      StrCpy $FlashrailKeepData "0"
      Goto flashrail_asked
    flashrail_keep_data:
      StrCpy $FlashrailKeepData "1"
    flashrail_asked:
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; The entry that starts Flashrail when you sign in.
  ;
  ; Removed always, and never subject to the question above: it is not the
  ; person's data, it is a pointer to a program that no longer exists.
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Flashrail"
  ; Task Manager's record of whether that entry may run, which outlives it.
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "Flashrail"

  ; The automations and reminders Flashrail asked Windows to run.
  ;
  ; Not a file and not a value Flashrail wrote for itself: this is work the Task
  ; Scheduler is holding on Flashrail's behalf, and it outlives the process, the
  ; reboot and the uninstall. A one-off timer deletes itself once it fires,
  ; but a pending one and every daily trigger survive, and what they start is
  ; flashrail.exe, which by then is gone. Kept, they would fail at three in the
  ; morning forever, in a log nobody reads.
  ;
  ; schtasks rather than deleting a folder: a task lives in the registry as
  ; well as on disk, so removing only the files leaves the service listing
  ; entries it can no longer run. /F so it does not stop to ask, and the
  ; result is discarded because a machine that never had a task is not an
  ; error worth showing somebody who is uninstalling.
  nsExec::ExecToLog '"$SYSDIR\schtasks.exe" /Delete /TN "Task Scheduler\Flashrail" /F'
  Pop $0


  ; The browser engine's cache for Flashrail's own windows. Nothing of theirs is in
  ; it that is not also in the folder below, so it goes without asking.
  RMDir /r "$LOCALAPPDATA\app.winters.flashrail"

  ${If} $FlashrailKeepData == "0"
    RMDir /r "$APPDATA\app.winters.flashrail"
  ${EndIf}
!macroend
