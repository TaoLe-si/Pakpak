; Pakpak NSIS hooks: clean up HKCU context menu & file associations on real uninstall.
; Skip cleanup during silent update/reinstall ($UpdateMode == 1) so user settings survive upgrades.
!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    nsExec::Exec '"$INSTDIR\${MAINBINARYNAME}.exe" --uninstall-cleanup'
    Pop $0
  ${EndIf}
!macroend
