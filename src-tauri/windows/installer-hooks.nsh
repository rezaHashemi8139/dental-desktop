; Steps added to Tauri's NSIS installer (bundle.windows.nsis.installerHooks).
;
; Colleagues and the phone app connect to this computer, so the installer adds a Windows
; firewall rule for the app, limited to the local subnet. The installer itself runs without
; administrator rights: only netsh asks for them. If that is refused, the installation goes
; on and Windows asks about the network when the app first listens.

; The usual height cuts off the second line of these titles, as the product name is long.
!define MUI_WELCOMEPAGE_TITLE_3LINES
!define MUI_FINISHPAGE_TITLE_3LINES

; Leaves 0 in $0 if the rule exists.
!macro FindNetworkRule
  nsExec::Exec '"$SYSDIR\netsh.exe" advfirewall firewall show rule name="${PRODUCTNAME} (local network)"'
  Pop $0
!macroend

!macro ChangeNetworkRule ACTION ARGUMENTS
  ExecShellWait "runas" "$SYSDIR\netsh.exe" 'advfirewall firewall ${ACTION} rule name="${PRODUCTNAME} (local network)" ${ARGUMENTS}' SW_HIDE
  ClearErrors
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ${If} $UpdateMode <> 1
  ${AndIfNot} ${Silent}
    !insertmacro FindNetworkRule
    ${If} $0 != 0
      !insertmacro ChangeNetworkRule add 'dir=in action=allow program="$INSTDIR\${MAINBINARYNAME}.exe" remoteip=localsubnet'
    ${EndIf}
  ${EndIf}
!macroend

; Before anything is removed: says what happens to the clinic database, which Tauri's
; uninstaller deletes only if "Delete the application data" is checked. Financial records are
; never sent to the server (LOCAL_ONLY_TABLES in localdb.rs), so deleting them is final.
!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
  ${AndIf} $PassiveMode <> 1
  ${AndIfNot} ${Silent}
  ${AndIf} ${FileExists} "$APPDATA\${BUNDLEID}\clinic.db"
    ${If} $DeleteAppDataCheckboxState = 1
      MessageBox MB_YESNOCANCEL|MB_ICONEXCLAMATION|MB_DEFBUTTON2 "WARNING: the whole clinic database on this computer will be deleted.$\r$\n$\r$\nPayments, expenses and other financial records are stored only on this computer. Without a backup they cannot be recovered. Changes not yet sent to the server are lost too.$\r$\n$\r$\nDelete the database?$\r$\n$\r$\nYes: remove the app and delete the database$\r$\nNo: remove the app and keep the database$\r$\nCancel: remove nothing" IDYES database_decided IDNO keep_database
      Quit
      keep_database:
      StrCpy $DeleteAppDataCheckboxState 0
      database_decided:
    ${Else}
      MessageBox MB_OKCANCEL|MB_ICONINFORMATION "The clinic database will NOT be deleted. It stays on this computer and is used again if you reinstall the app.$\r$\n$\r$\nOK: remove the app and keep the database$\r$\nCancel: remove nothing" IDOK +2
      Quit
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
  ${AndIfNot} ${Silent}
    !insertmacro FindNetworkRule
    ${If} $0 = 0
      !insertmacro ChangeNetworkRule delete ""
    ${EndIf}
  ${EndIf}
!macroend
