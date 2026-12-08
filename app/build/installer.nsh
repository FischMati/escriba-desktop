; Instalador Windows de Escriba (electron-builder nsis.include).
;
; En actualizaciones corre el desinstalador anterior; si falla (#126), continúa sobreescribiendo
; los binarios sin tocar jamás la bóveda ni los datos del usuario (`deleteAppDataOnUninstall: false`).
!include LogicLib.nsh

!macro customUnInstallCheck
  ${If} ${Errors}
    DetailPrint `El desinstalador anterior no inició; instalando encima.`
  ${ElseIf} $R0 != 0
    DetailPrint `El desinstalador anterior falló (código $R0); instalando encima.`
  ${EndIf}
  ClearErrors
!macroend

!macro customUnInstallCheckCurrentUser
  ${If} ${Errors}
    DetailPrint `El desinstalador anterior no inició; instalando encima.`
  ${ElseIf} $R0 != 0
    DetailPrint `El desinstalador anterior falló (código $R0); instalando encima.`
  ${EndIf}
  ClearErrors
!macroend

; Luego de elegir carpeta de instalación, pregunta dónde guardar los modelos locales (5 a 12 GB).
; La ruta se guarda en %APPDATA%\Escriba\models-dir.txt (leído por src/main/paths.ts).
!include nsDialogs.nsh

!macro customInstallMode
  StrCpy $isForceCurrentInstall "1"
!macroend

!ifndef BUILD_UNINSTALLER
Var ModelsDir
Var ModelsField

Function modelsPageCreate
  ${If} ${Silent}
    Abort
  ${EndIf}
  ${If} ${FileExists} "$APPDATA\Escriba\models-dir.txt"
    Abort
  ${EndIf}
  ${If} ${FileExists} "$APPDATA\Escriba\models\*.*"
    Abort
  ${EndIf}
  StrCpy $ModelsDir "$APPDATA\Escriba\models"
  GetDlgItem $0 $HWNDPARENT 1037
  SendMessage $0 ${WM_SETTEXT} 0 "STR:Elegí dónde guardar los modelos locales"
  GetDlgItem $0 $HWNDPARENT 1038
  SendMessage $0 ${WM_SETTEXT} 0 "STR:Ocupan varios GB; conviene un disco con espacio libre."
  nsDialogs::Create 1018
  Pop $0
  ${NSD_CreateLabel} 0 0 100% 36u "Escriba descarga sus modelos de transcripción y resumen una sola vez (entre 5 y 12 GB). Elegí la carpeta donde guardarlos."
  Pop $0
  ${NSD_CreateDirRequest} 0 44u 76% 13u "$ModelsDir"
  Pop $ModelsField
  ${NSD_CreateBrowseButton} 78% 43u 22% 15u "Examinar..."
  Pop $0
  ${NSD_OnClick} $0 modelsBrowse
  nsDialogs::Show
FunctionEnd

Function modelsBrowse
  ${NSD_GetText} $ModelsField $0
  nsDialogs::SelectFolderDialog "Carpeta para los modelos locales de Escriba" "$0"
  Pop $0
  ${If} $0 != error
    ${NSD_SetText} $ModelsField "$0"
  ${EndIf}
FunctionEnd

Function modelsPageLeave
  ${NSD_GetText} $ModelsField $ModelsDir
  ${If} $ModelsDir == ""
  ${OrIf} $ModelsDir == "$APPDATA\Escriba\models"
    Return
  ${EndIf}
  CreateDirectory "$ModelsDir"
  ${IfNot} ${FileExists} "$ModelsDir\*.*"
    MessageBox MB_ICONEXCLAMATION "Escriba no puede usar esa carpeta. Elegí otra."
    Abort
  ${EndIf}
  CreateDirectory "$APPDATA\Escriba"
  FileOpen $0 "$APPDATA\Escriba\models-dir.txt" w
  FileWriteWord $0 0xFEFF
  FileWriteUTF16LE $0 "$ModelsDir"
  FileClose $0
FunctionEnd
!endif

!macro customPageAfterChangeDir
  Page custom modelsPageCreate modelsPageLeave
!macroend
