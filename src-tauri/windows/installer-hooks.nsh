; Steps added to Tauri's NSIS installer (bundle.windows.nsis.installerHooks).
;
; Colleagues and the phone app connect to this computer, so the installer adds a Windows
; firewall rule for the app, limited to the local subnet. The installer itself runs without
; administrator rights: only netsh asks for them. If that is refused, the installation goes
; on and Windows asks about the network when the app first listens.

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

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
  ${AndIfNot} ${Silent}
    !insertmacro FindNetworkRule
    ${If} $0 = 0
      !insertmacro ChangeNetworkRule delete ""
    ${EndIf}
  ${EndIf}
!macroend
