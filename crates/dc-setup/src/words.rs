//! The setup's texts in the languages it speaks. English is what the code, the log, the standard error stream and the
//! copied details hold; a text is looked up here at the moment it is drawn.
//!
//! The language is the one the app names when it starts an update (`GRAVECORD_SETUP_LANGUAGE`), else the one Windows
//! shows its own windows in, else English.

use std::sync::OnceLock;

/// The environment variable that names the language of the app, as Discord writes it (`de`, `pt-BR`).
pub const LANGUAGE: &str = "GRAVECORD_SETUP_LANGUAGE";

/// The columns after English.
const LANGUAGES: [&str; 6] = ["tr", "de", "es", "fr", "pt", "ru"];

/// English, then [`LANGUAGES`]. `{}` stands for a value: a path, a version, a number, what Windows said.
type Row = [&'static str; 1 + LANGUAGES.len()];

const ROWS: &[Row] = &[
    [
        "gravecord setup",
        "gravecord kurulumu",
        "gravecord-Setup",
        "Instalación de gravecord",
        "Installation de gravecord",
        "Instalação do gravecord",
        "Установка gravecord",
    ],
    [
        "gravecord Updater",
        "gravecord güncelleyici",
        "gravecord-Updater",
        "Actualizador de gravecord",
        "Mise à jour de gravecord",
        "Atualizador do gravecord",
        "Обновление gravecord",
    ],
    [
        "Native Discord client",
        "Yerel Discord istemcisi",
        "Nativer Discord-Client",
        "Cliente nativo de Discord",
        "Client Discord natif",
        "Cliente nativo do Discord",
        "Нативный клиент Discord",
    ],
    [
        "Native Discord client  \u{b7}  version {}",
        "Yerel Discord istemcisi  \u{b7}  sürüm {}",
        "Nativer Discord-Client  \u{b7}  Version {}",
        "Cliente nativo de Discord  \u{b7}  versión {}",
        "Client Discord natif  \u{b7}  version {}",
        "Cliente nativo do Discord  \u{b7}  versão {}",
        "Нативный клиент Discord  \u{b7}  версия {}",
    ],
    [
        "Install location",
        "Kurulum konumu",
        "Installationsordner",
        "Carpeta de instalación",
        "Dossier d'installation",
        "Pasta de instalação",
        "Папка для установки",
    ],
    [
        "Change",
        "Değiştir",
        "Ändern",
        "Cambiar",
        "Modifier",
        "Mudar",
        "Изменить",
    ],
    [
        "Create a desktop shortcut",
        "Masaüstü kısayolu oluştur",
        "Desktop-Verknüpfung erstellen",
        "Crear un acceso directo en el escritorio",
        "Créer un raccourci sur le bureau",
        "Criar um atalho na área de trabalho",
        "Создать ярлык на рабочем столе",
    ],
    [
        "gravecord is already installed here. Setup updates it and keeps your settings.",
        "gravecord burada zaten kurulu. Kurulum onu günceller ve ayarlarını korur.",
        "gravecord ist hier schon installiert. Das Setup aktualisiert es und behält deine Einstellungen.",
        "gravecord ya está instalado aquí. Se actualizará y se conservarán tus ajustes.",
        "gravecord est déjà installé ici. Il sera mis à jour et tes paramètres seront conservés.",
        "O gravecord já está instalado aqui. Ele será atualizado e suas configurações serão mantidas.",
        "gravecord здесь уже установлен. Он будет обновлён, а ваши настройки сохранятся.",
    ],
    [
        "Installs for your user only. No administrator rights needed.",
        "Yalnızca senin kullanıcın için kurulur. Yönetici hakkı gerekmez.",
        "Wird nur für dein Benutzerkonto installiert. Administratorrechte sind nicht nötig.",
        "Se instala solo para tu usuario. No hacen falta permisos de administrador.",
        "S'installe uniquement pour ton compte. Aucun droit d'administrateur n'est nécessaire.",
        "Instala só para o seu usuário. Não precisa de permissão de administrador.",
        "Устанавливается только для вашей учётной записи. Права администратора не нужны.",
    ],
    [
        "Update",
        "Güncelle",
        "Aktualisieren",
        "Actualizar",
        "Mettre à jour",
        "Atualizar",
        "Обновить",
    ],
    [
        "Install",
        "Kur",
        "Installieren",
        "Instalar",
        "Installer",
        "Instalar",
        "Установить",
    ],
    [
        "Updating gravecord",
        "gravecord güncelleniyor",
        "gravecord wird aktualisiert",
        "Actualizando gravecord",
        "Mise à jour de gravecord",
        "Atualizando o gravecord",
        "Обновление gravecord",
    ],
    [
        "Installing gravecord",
        "gravecord kuruluyor",
        "gravecord wird installiert",
        "Instalando gravecord",
        "Installation de gravecord",
        "Instalando o gravecord",
        "Установка gravecord",
    ],
    [
        "{}%",
        "%{}",
        "{}\u{a0}%",
        "{}\u{a0}%",
        "{}\u{a0}%",
        "{}%",
        "{}\u{a0}%",
    ],
    [
        "Please keep this window open.",
        "Lütfen bu pencereyi açık tut.",
        "Bitte lass dieses Fenster geöffnet.",
        "No cierres esta ventana.",
        "Garde cette fenêtre ouverte.",
        "Não feche esta janela.",
        "Не закрывайте это окно.",
    ],
    [
        "gravecord is updated.",
        "gravecord güncellendi.",
        "gravecord ist aktualisiert.",
        "gravecord está actualizado.",
        "gravecord est à jour.",
        "O gravecord foi atualizado.",
        "gravecord обновлён.",
    ],
    [
        "gravecord is installed.",
        "gravecord kuruldu.",
        "gravecord ist installiert.",
        "gravecord está instalado.",
        "gravecord est installé.",
        "O gravecord foi instalado.",
        "gravecord установлен.",
    ],
    [
        "Start it now, or open it later from the Start menu.",
        "Şimdi başlat ya da daha sonra Başlat menüsünden aç.",
        "Starte es jetzt oder öffne es später über das Startmenü.",
        "Ábrelo ahora o más tarde desde el menú Inicio.",
        "Lance-le maintenant ou plus tard depuis le menu Démarrer.",
        "Abra agora ou depois pelo menu Iniciar.",
        "Запустите его сейчас или позже из меню «Пуск».",
    ],
    [
        "Close",
        "Kapat",
        "Schließen",
        "Cerrar",
        "Fermer",
        "Fechar",
        "Закрыть",
    ],
    [
        "Launch gravecord",
        "gravecord'u başlat",
        "gravecord starten",
        "Abrir gravecord",
        "Lancer gravecord",
        "Abrir o gravecord",
        "Запустить gravecord",
    ],
    [
        "Setup could not finish",
        "Kurulum tamamlanamadı",
        "Setup nicht abgeschlossen",
        "Instalación no completada",
        "L'installation a échoué",
        "A instalação não foi concluída",
        "Не удалось завершить установку",
    ],
    [
        "Close any program that may be using gravecord, then run setup again. If it still fails, copy the details and send them with your report.",
        "gravecord'u kullanıyor olabilecek programları kapat ve kurulumu yeniden çalıştır. Yine olmazsa ayrıntıları kopyalayıp bildirimine ekle.",
        "Schließe Programme, die gravecord verwenden könnten, und starte das Setup erneut. Klappt es nicht, schick die kopierten Details mit deiner Meldung.",
        "Cierra los programas que puedan estar usando gravecord e inicia la instalación de nuevo. Si vuelve a fallar, copia los detalles y envíalos con tu informe.",
        "Ferme les programmes qui pourraient utiliser gravecord, puis relance l'installation. Si elle échoue encore, copie les détails et joins-les à ton signalement.",
        "Feche os programas que possam estar usando o gravecord e execute a instalação de novo. Se ainda falhar, copie os detalhes e envie com o seu relato.",
        "Закройте программы, использующие gravecord, и запустите установку снова. Если не поможет, приложите скопированные сведения к сообщению об ошибке.",
    ],
    [
        "Copy details",
        "Ayrıntıları kopyala",
        "Details kopieren",
        "Copiar detalles",
        "Copier les détails",
        "Copiar detalhes",
        "Копировать",
    ],
    [
        "Copied",
        "Kopyalandı",
        "Kopiert",
        "Copiado",
        "Copié",
        "Copiado",
        "Скопировано",
    ],
    [
        "Could not copy",
        "Kopyalanamadı",
        "Nicht kopiert",
        "No se pudo copiar",
        "Échec de la copie",
        "Não copiado",
        "Не скопировано",
    ],
    [
        "The WebView2 Runtime is not installed. Captcha and activities need it.",
        "WebView2 Runtime kurulu değil. Captcha ve etkinlikler için gerekli.",
        "Die WebView2-Runtime fehlt. Captchas und Aktivitäten brauchen sie.",
        "WebView2 Runtime no está instalado. Lo necesitan los captchas y las actividades.",
        "WebView2 Runtime n'est pas installé. Les captchas et les activités en ont besoin.",
        "O WebView2 Runtime não está instalado. Captchas e atividades precisam dele.",
        "WebView2 Runtime не установлен. Он нужен для капчи и активностей.",
    ],
    [
        "Open the Microsoft download page",
        "Microsoft indirme sayfasını aç",
        "Downloadseite von Microsoft öffnen",
        "Abrir la página de descarga de Microsoft",
        "Page de téléchargement de Microsoft",
        "Abrir a página de download da Microsoft",
        "Открыть страницу загрузки Microsoft",
    ],
    [
        "Choose another folder",
        "Başka bir klasör seç",
        "Anderen Ordner auswählen",
        "Elige otra carpeta",
        "Choisis un autre dossier",
        "Escolha outra pasta",
        "Выберите другую папку",
    ],
    [
        "Choose where to install gravecord",
        "gravecord'un kurulacağı yeri seç",
        "Wähle aus, wo gravecord installiert werden soll",
        "Elige dónde instalar gravecord",
        "Choisis où installer gravecord",
        "Escolha onde instalar o gravecord",
        "Выберите, куда установить gravecord",
    ],
    [
        "This setup file has no program attached. Download gravecord-setup.exe again.",
        "Bu kurulum dosyasının içinde program yok. gravecord-setup.exe dosyasını yeniden indir.",
        "Diese Setup-Datei enthält kein Programm. Lade gravecord-setup.exe erneut herunter.",
        "Este instalador no contiene ningún programa. Descarga gravecord-setup.exe de nuevo.",
        "Ce fichier d'installation ne contient aucun programme. Télécharge à nouveau gravecord-setup.exe.",
        "Este instalador não contém nenhum programa. Baixe o gravecord-setup.exe de novo.",
        "В этом установочном файле нет программы. Скачайте gravecord-setup.exe ещё раз.",
    ],
    [
        "gravecord is still running; close it and run setup again.",
        "gravecord hâlâ çalışıyor. Kapatıp kurulumu yeniden çalıştır.",
        "gravecord läuft noch. Schließe es und starte das Setup erneut.",
        "gravecord sigue abierto. Ciérralo e inicia la instalación de nuevo.",
        "gravecord est encore ouvert. Ferme-le et relance l'installation.",
        "O gravecord ainda está aberto. Feche-o e execute a instalação de novo.",
        "gravecord всё ещё запущен. Закройте его и запустите установку снова.",
    ],
    [
        "Preparing",
        "Hazırlanıyor",
        "Wird vorbereitet",
        "Preparando",
        "Préparation",
        "Preparando",
        "Подготовка",
    ],
    [
        "Copying files",
        "Dosyalar kopyalanıyor",
        "Dateien werden kopiert",
        "Copiando archivos",
        "Copie des fichiers",
        "Copiando arquivos",
        "Копирование файлов",
    ],
    [
        "Creating shortcuts",
        "Kısayollar oluşturuluyor",
        "Verknüpfungen werden erstellt",
        "Creando accesos directos",
        "Création des raccourcis",
        "Criando atalhos",
        "Создание ярлыков",
    ],
    [
        "Finishing",
        "Tamamlanıyor",
        "Wird abgeschlossen",
        "Terminando",
        "Finalisation",
        "Finalizando",
        "Завершение",
    ],
    [
        "Uninstall gravecord",
        "gravecord'u kaldır",
        "gravecord deinstallieren",
        "Desinstalar gravecord",
        "Désinstaller gravecord",
        "Desinstalar o gravecord",
        "Удаление gravecord",
    ],
    [
        "Remove gravecord from {}?",
        "gravecord şu klasörden kaldırılsın mı: {}?",
        "gravecord aus {} entfernen?",
        "¿Eliminar gravecord de {}?",
        "Supprimer gravecord de {}\u{a0}?",
        "Remover o gravecord de {}?",
        "Удалить gravecord из {}?",
    ],
    [
        "Keep your settings and sign-in data?\n\n{}\n\nIf you keep it, a later install picks up where you left off.",
        "Ayarların ve oturum bilgilerin kalsın mı?\n\n{}\n\nKalırsa sonraki kurulum kaldığın yerden devam eder.",
        "Einstellungen und Anmeldedaten behalten?\n\n{}\n\nWenn du sie behältst, machst du bei der nächsten Installation dort weiter, wo du aufgehört hast.",
        "¿Conservar tus ajustes y tus datos de inicio de sesión?\n\n{}\n\nSi los conservas, la próxima instalación seguirá donde lo dejaste.",
        "Conserver tes paramètres et tes données de connexion\u{a0}?\n\n{}\n\nSi tu les conserves, tu reprendras où tu t'étais arrêté à la prochaine installation.",
        "Manter suas configurações e seus dados de login?\n\n{}\n\nSe você mantiver, a próxima instalação continua de onde você parou.",
        "Сохранить настройки и данные для входа?\n\n{}\n\nЕсли сохранить, после новой установки всё останется как было.",
    ],
    [
        "Cancel",
        "İptal",
        "Abbrechen",
        "Cancelar",
        "Annuler",
        "Cancelar",
        "Отмена",
    ],
    [
        "Remove",
        "Kaldır",
        "Entfernen",
        "Eliminar",
        "Supprimer",
        "Remover",
        "Удалить",
    ],
    [
        "Delete data",
        "Verileri sil",
        "Daten löschen",
        "Eliminar datos",
        "Supprimer les données",
        "Excluir dados",
        "Удалить данные",
    ],
    [
        "Keep data",
        "Verileri koru",
        "Daten behalten",
        "Conservar datos",
        "Conserver les données",
        "Manter dados",
        "Сохранить данные",
    ],
    [
        "gravecord was removed.",
        "gravecord kaldırıldı.",
        "gravecord wurde entfernt.",
        "gravecord se ha eliminado.",
        "gravecord a été supprimé.",
        "O gravecord foi removido.",
        "gravecord удалён.",
    ],
    [
        "gravecord is running",
        "gravecord çalışıyor",
        "gravecord läuft",
        "gravecord está abierto",
        "gravecord est ouvert",
        "O gravecord está aberto",
        "gravecord запущен",
    ],
    [
        "gravecord is still open. Close it, then choose Retry.",
        "gravecord hâlâ açık. Kapat ve Yeniden Dene'yi seç.",
        "gravecord ist noch geöffnet. Schließe es und wähle dann „Erneut versuchen“.",
        "gravecord sigue abierto. Ciérralo y elige Reintentar.",
        "gravecord est encore ouvert. Ferme-le, puis choisis Réessayer.",
        "O gravecord ainda está aberto. Feche-o e escolha Tentar novamente.",
        "gravecord ещё открыт. Закройте его и нажмите «Повторить».",
    ],
    [
        "Retry",
        "Yeniden Dene",
        "Erneut versuchen",
        "Reintentar",
        "Réessayer",
        "Tentar novamente",
        "Повторить",
    ],
    [
        "Installing update\u{2026}",
        "Güncelleme kuruluyor\u{2026}",
        "Update wird installiert\u{2026}",
        "Instalando actualización\u{2026}",
        "Installation de la mise à jour\u{2026}",
        "Instalando atualização\u{2026}",
        "Установка обновления\u{2026}",
    ],
    [
        "Checking update package\u{2026}",
        "Güncelleme paketi denetleniyor\u{2026}",
        "Updatepaket wird geprüft\u{2026}",
        "Comprobando el paquete\u{2026}",
        "Vérification du paquet\u{2026}",
        "Verificando o pacote\u{2026}",
        "Проверка пакета обновления\u{2026}",
    ],
    [
        "Closing gravecord\u{2026}",
        "gravecord kapatılıyor\u{2026}",
        "gravecord wird geschlossen\u{2026}",
        "Cerrando gravecord\u{2026}",
        "Fermeture de gravecord\u{2026}",
        "Fechando o gravecord\u{2026}",
        "Закрытие gravecord\u{2026}",
    ],
    [
        "Starting gravecord\u{2026}",
        "gravecord başlatılıyor\u{2026}",
        "gravecord wird gestartet\u{2026}",
        "Iniciando gravecord\u{2026}",
        "Lancement de gravecord\u{2026}",
        "Iniciando o gravecord\u{2026}",
        "Запуск gravecord\u{2026}",
    ],
    [
        "Launching new version\u{2026}",
        "Yeni sürüm açılıyor\u{2026}",
        "Neue Version wird gestartet\u{2026}",
        "Abriendo la nueva versión\u{2026}",
        "Ouverture de la nouvelle version\u{2026}",
        "Abrindo a nova versão\u{2026}",
        "Открывается новая версия\u{2026}",
    ],
    [
        "Finishing update \u{2014} please wait\u{2026}",
        "Güncelleme bitiyor, lütfen bekle\u{2026}",
        "Wird abgeschlossen, bitte warten\u{2026}",
        "Terminando, espera\u{2026}",
        "Fin de la mise à jour, patiente\u{2026}",
        "Finalizando a atualização, aguarde\u{2026}",
        "Завершение, подождите\u{2026}",
    ],
    [
        "Update could not finish",
        "Güncelleme tamamlanamadı",
        "Update nicht abgeschlossen",
        "No se pudo actualizar",
        "La mise à jour a échoué",
        "A atualização não foi concluída",
        "Не удалось обновить",
    ],
    [
        "Retry update",
        "Yeniden dene",
        "Update erneut versuchen",
        "Volver a intentarlo",
        "Réessayer",
        "Tentar novamente",
        "Повторить обновление",
    ],
    [
        "Open gravecord",
        "gravecord'u aç",
        "Öffnen",
        "Abrir",
        "Ouvrir",
        "Abrir",
        "Открыть",
    ],
    [
        "Copy",
        "Kopyala",
        "Kopieren",
        "Copiar",
        "Copier",
        "Copiar",
        "Копировать",
    ],
    [
        "Failed",
        "Olmadı",
        "Fehler",
        "Error",
        "Échec",
        "Falhou",
        "Ошибка",
    ],
    [
        "gravecord is still running. Close it and click Retry update.",
        "gravecord hâlâ çalışıyor. Kapatıp Yeniden dene'ye tıkla.",
        "gravecord läuft noch. Schließe es und klicke auf „Update erneut versuchen“.",
        "gravecord sigue abierto. Ciérralo y haz clic en Volver a intentarlo.",
        "gravecord est encore ouvert. Ferme-le et clique sur Réessayer.",
        "O gravecord ainda está aberto. Feche-o e clique em Tentar novamente.",
        "gravecord всё ещё запущен. Закройте его и нажмите «Повторить обновление».",
    ],
    [
        "This file only updates gravecord from inside the app. Download gravecord-setup.exe instead.",
        "Bu dosya gravecord'u yalnızca uygulamanın içinden günceller. Bunun yerine gravecord-setup.exe dosyasını indir.",
        "Diese Datei aktualisiert gravecord nur aus der App heraus. Lade stattdessen gravecord-setup.exe herunter.",
        "Este archivo solo actualiza gravecord desde la propia aplicación. Descarga gravecord-setup.exe en su lugar.",
        "Ce fichier ne met à jour gravecord que depuis l'application. Télécharge plutôt gravecord-setup.exe.",
        "Este arquivo só atualiza o gravecord de dentro do aplicativo. Baixe o gravecord-setup.exe.",
        "Этот файл обновляет gravecord только из самого приложения. Скачайте вместо него gravecord-setup.exe.",
    ],
    [
        "The setup file is damaged: its contents do not match the checksum stored in it. Download gravecord-setup.exe again.",
        "Kurulum dosyası bozuk: içeriği, içindeki sağlama toplamıyla uyuşmuyor. gravecord-setup.exe dosyasını yeniden indir.",
        "Die Setup-Datei ist beschädigt: Ihr Inhalt passt nicht zur gespeicherten Prüfsumme. Lade gravecord-setup.exe erneut herunter.",
        "El instalador está dañado: su contenido no coincide con la suma de comprobación guardada. Descarga gravecord-setup.exe de nuevo.",
        "Le fichier d'installation est endommagé\u{a0}: son contenu ne correspond pas à la somme de contrôle enregistrée. Télécharge à nouveau gravecord-setup.exe.",
        "O instalador está corrompido: o conteúdo não corresponde à soma de verificação gravada nele. Baixe o gravecord-setup.exe de novo.",
        "Установочный файл повреждён: его содержимое не совпадает с записанной контрольной суммой. Скачайте gravecord-setup.exe ещё раз.",
    ],
    [
        "This update is for another version of gravecord than the one installed here. Download gravecord-setup.exe instead.",
        "Bu güncelleme, burada kurulu olandan başka bir gravecord sürümü için. Bunun yerine gravecord-setup.exe dosyasını indir.",
        "Dieses Update ist für eine andere Version von gravecord als die hier installierte. Lade stattdessen gravecord-setup.exe herunter.",
        "Esta actualización es para otra versión de gravecord, no para la instalada aquí. Descarga gravecord-setup.exe en su lugar.",
        "Cette mise à jour est prévue pour une autre version de gravecord que celle installée ici. Télécharge plutôt gravecord-setup.exe.",
        "Esta atualização é para outra versão do gravecord, não para a instalada aqui. Baixe o gravecord-setup.exe.",
        "Это обновление для другой версии gravecord, а не для установленной здесь. Скачайте вместо него gravecord-setup.exe.",
    ],
    [
        "This setup file was packaged by an older version and cannot be verified. Download gravecord-setup.exe again.",
        "Bu kurulum dosyası eski bir sürümle hazırlanmış ve doğrulanamıyor. gravecord-setup.exe dosyasını yeniden indir.",
        "Diese Setup-Datei stammt von einer älteren Version und lässt sich nicht überprüfen. Lade gravecord-setup.exe erneut herunter.",
        "Este instalador se creó con una versión anterior y no se puede verificar. Descarga gravecord-setup.exe de nuevo.",
        "Ce fichier d'installation vient d'une ancienne version et ne peut pas être vérifié. Télécharge à nouveau gravecord-setup.exe.",
        "Este instalador foi criado por uma versão mais antiga e não pode ser verificado. Baixe o gravecord-setup.exe de novo.",
        "Этот установочный файл собран старой версией, и его нельзя проверить. Скачайте gravecord-setup.exe ещё раз.",
    ],
    [
        "payload is truncated",
        "Kurulum dosyası eksik.",
        "Die Setup-Datei ist unvollständig.",
        "El instalador está incompleto.",
        "Le fichier d'installation est incomplet.",
        "O instalador está incompleto.",
        "Установочный файл неполный.",
    ],
    [
        "this setup has no payload",
        "Bu kurulum dosyasının içinde program yok.",
        "Diese Setup-Datei enthält kein Programm.",
        "Este instalador no contiene ningún programa.",
        "Ce fichier d'installation ne contient aucun programme.",
        "Este instalador não contém nenhum programa.",
        "В этом установочном файле нет программы.",
    ],
    [
        "Could not write {}",
        "Yazılamadı: {}",
        "{} konnte nicht geschrieben werden",
        "No se pudo escribir {}",
        "Impossible d'écrire {}",
        "Não foi possível gravar {}",
        "Не удалось записать {}",
    ],
    [
        "Could not verify {}",
        "Doğrulanamadı: {}",
        "{} konnte nicht überprüft werden",
        "No se pudo comprobar {}",
        "Impossible de vérifier {}",
        "Não foi possível verificar {}",
        "Не удалось проверить {}",
    ],
    [
        "{} was not written correctly (disk full?)",
        "{} doğru yazılamadı (disk dolu mu?)",
        "{} wurde nicht richtig geschrieben (Datenträger voll?)",
        "{} no se escribió correctamente (¿disco lleno?)",
        "{} n'a pas été écrit correctement (disque plein\u{a0}?)",
        "{} não foi gravado corretamente (disco cheio?)",
        "{}: файл записан неправильно (диск заполнен?)",
    ],
    [
        "Could not replace {}: {}. Nothing was changed; close gravecord and run setup again.",
        "{} değiştirilemedi: {}. Hiçbir şey değişmedi. gravecord'u kapatıp kurulumu yeniden çalıştır.",
        "{} konnte nicht ersetzt werden: {}. Es wurde nichts geändert. Schließe gravecord und starte das Setup erneut.",
        "No se pudo reemplazar {}: {}. No se ha cambiado nada. Cierra gravecord e inicia la instalación de nuevo.",
        "Impossible de remplacer {}\u{a0}: {}. Rien n'a été modifié. Ferme gravecord et relance l'installation.",
        "Não foi possível substituir {}: {}. Nada foi alterado. Feche o gravecord e execute a instalação de novo.",
        "Не удалось заменить {}: {}. Ничего не изменено. Закройте gravecord и запустите установку снова.",
    ],
    [
        "Could not create {}",
        "Oluşturulamadı: {}",
        "{} konnte nicht erstellt werden",
        "No se pudo crear {}",
        "Impossible de créer {}",
        "Não foi possível criar {}",
        "Не удалось создать {}",
    ],
    [
        "{} is not a gravecord install (no {}).",
        "{} bir gravecord kurulumu değil ({} yok).",
        "{} ist keine gravecord-Installation ({} fehlt).",
        "{} no es una instalación de gravecord (falta {}).",
        "{} n'est pas une installation de gravecord ({} manque).",
        "{} não é uma instalação do gravecord (falta {}).",
        "{}: здесь нет установки gravecord (нет {}).",
    ],
    [
        "Could not remove: {} (is gravecord still running?)",
        "Kaldırılamadı: {} (gravecord hâlâ çalışıyor mu?)",
        "Konnte nicht entfernt werden: {} (läuft gravecord noch?)",
        "No se pudo eliminar: {} (¿sigue abierto gravecord?)",
        "Impossible de supprimer\u{a0}: {} (gravecord est-il encore ouvert\u{a0}?)",
        "Não foi possível remover: {} (o gravecord ainda está aberto?)",
        "Не удалось удалить: {} (gravecord ещё запущен?)",
    ],
    [
        "Could not remove {}",
        "Kaldırılamadı: {}",
        "{} konnte nicht entfernt werden",
        "No se pudo eliminar {}",
        "Impossible de supprimer {}",
        "Não foi possível remover {}",
        "Не удалось удалить {}",
    ],
    [
        "Could not create the shortcut {}",
        "Kısayol oluşturulamadı: {}",
        "Die Verknüpfung {} konnte nicht erstellt werden",
        "No se pudo crear el acceso directo {}",
        "Impossible de créer le raccourci {}",
        "Não foi possível criar o atalho {}",
        "Не удалось создать ярлык {}",
    ],
    [
        "Could not write the Apps & features entry",
        "Uygulamalar ve özellikler kaydı yazılamadı",
        "Der Eintrag in „Apps & Features“ konnte nicht geschrieben werden",
        "No se pudo escribir la entrada de Aplicaciones y características",
        "Impossible d'écrire l'entrée dans Applications et fonctionnalités",
        "Não foi possível gravar a entrada em Aplicativos e recursos",
        "Не удалось сделать запись в «Приложениях и возможностях»",
    ],
    [
        "Could not open {}",
        "Açılamadı: {}",
        "{} konnte nicht geöffnet werden",
        "No se pudo abrir {}",
        "Impossible d'ouvrir {}",
        "Não foi possível abrir {}",
        "Не удалось открыть {}",
    ],
    [
        "The install location must be a full path.",
        "Kurulum konumu tam bir yol olmalı.",
        "Der Installationsordner muss ein vollständiger Pfad sein.",
        "La carpeta de instalación debe ser una ruta completa.",
        "Le dossier d'installation doit être un chemin complet.",
        "A pasta de instalação precisa ser um caminho completo.",
        "Папка для установки должна быть указана полным путём.",
    ],
    [
        "The install location must not contain \"..\".",
        "Kurulum konumunda \"..\" olamaz.",
        "Der Installationsordner darf kein \"..\" enthalten.",
        "La carpeta de instalación no puede contener \"..\".",
        "Le dossier d'installation ne doit pas contenir \"..\".",
        "A pasta de instalação não pode conter \"..\".",
        "Путь к папке не должен содержать \"..\".",
    ],
    [
        "Pick a folder, not a drive.",
        "Bir sürücü değil, klasör seç.",
        "Wähle einen Ordner aus, kein Laufwerk.",
        "Elige una carpeta, no una unidad.",
        "Choisis un dossier, pas un lecteur.",
        "Escolha uma pasta, não uma unidade.",
        "Выберите папку, а не диск.",
    ],
    [
        "Pick a folder you own; this one needs administrator rights.",
        "Sana ait bir klasör seç. Bunun için yönetici hakları gerekiyor.",
        "Wähle einen eigenen Ordner aus. Für diesen brauchst du Administratorrechte.",
        "Elige una carpeta tuya. Esta necesita permisos de administrador.",
        "Choisis un dossier qui t'appartient. Celui-ci demande des droits d'administrateur.",
        "Escolha uma pasta sua. Esta precisa de permissão de administrador.",
        "Выберите свою папку. Для этой нужны права администратора.",
    ],
    [
        "Pick a folder inside your own user folder.",
        "Kendi kullanıcı klasörünün içinden bir klasör seç.",
        "Wähle einen Ordner in deinem Benutzerordner aus.",
        "Elige una carpeta dentro de tu carpeta de usuario.",
        "Choisis un dossier dans ton dossier utilisateur.",
        "Escolha uma pasta dentro da sua pasta de usuário.",
        "Выберите папку внутри своей папки пользователя.",
    ],
    [
        "Pick a folder inside your user folder, not the user folder itself.",
        "Kullanıcı klasörünün kendisini değil, içinden bir klasör seç.",
        "Wähle einen Ordner in deinem Benutzerordner aus, nicht den Benutzerordner selbst.",
        "Elige una carpeta dentro de tu carpeta de usuario, no la propia carpeta.",
        "Choisis un dossier dans ton dossier utilisateur, pas le dossier utilisateur lui-même.",
        "Escolha uma pasta dentro da sua pasta de usuário, não a própria pasta.",
        "Выберите папку внутри папки пользователя, а не саму эту папку.",
    ],
    [
        "{} holds your gravecord settings and sign-in; pick another folder.",
        "{} klasöründe gravecord ayarların ve oturum bilgilerin var. Başka bir klasör seç.",
        "In {} liegen deine gravecord-Einstellungen und Anmeldedaten. Wähle einen anderen Ordner aus.",
        "{} contiene tus ajustes de gravecord y tu inicio de sesión. Elige otra carpeta.",
        "{} contient tes paramètres gravecord et ta connexion. Choisis un autre dossier.",
        "{} guarda suas configurações do gravecord e seu login. Escolha outra pasta.",
        "{}: здесь хранятся настройки gravecord и данные для входа. Выберите другую папку.",
    ],
];

/// The column of a language tag: `None` for English and for a language that is not here.
fn column(tag: &str) -> Option<usize> {
    let language = tag.split(['-', '_']).next().unwrap_or_default();
    LANGUAGES
        .iter()
        .position(|known| known.eq_ignore_ascii_case(language))
        .map(|at| at + 1)
}

/// The column the setup speaks, settled once.
fn chosen() -> Option<usize> {
    static CHOSEN: OnceLock<Option<usize>> = OnceLock::new();
    *CHOSEN.get_or_init(|| {
        if cfg!(test) {
            return None;
        }
        match std::env::var(LANGUAGE) {
            Ok(tag) if !tag.is_empty() => column(&tag),
            _ => column(system_language()),
        }
    })
}

#[cfg(windows)]
fn system_language() -> &'static str {
    language_of(crate::winsys::ui_language())
}

#[cfg(not(windows))]
fn system_language() -> &'static str {
    ""
}

/// The language of a Windows language identifier; its low ten bits name it, the rest the country.
#[cfg_attr(not(windows), expect(dead_code))]
fn language_of(id: u16) -> &'static str {
    match id & 0x3ff {
        0x07 => "de",
        0x0a => "es",
        0x0c => "fr",
        0x16 => "pt",
        0x19 => "ru",
        0x1f => "tr",
        _ => "en",
    }
}

/// `english` in the setup's language, or as it is when it has no translation.
pub fn tr(english: &str) -> &str {
    text_in(chosen(), english)
}

fn text_in(column: Option<usize>, english: &str) -> &str {
    column
        .and_then(|column| Some(ROWS.iter().find(|row| row[0] == english)?[column]))
        .unwrap_or(english)
}

/// `english` in the setup's language with its `{}` filled in, in order.
pub fn fill(english: &str, values: &[&str]) -> String {
    filled(tr(english), values)
}

pub(crate) fn filled(text: &str, values: &[&str]) -> String {
    let mut values = values.iter();
    let mut parts = text.split("{}");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        out.push_str(values.next().copied().unwrap_or_default());
        out.push_str(part);
    }
    out
}

/// A finished English message in the setup's language: the row whose text it is, whatever stands for the `{}`. What
/// has no row, such as the words of Windows itself, stays as it is.
pub fn said(message: &str) -> String {
    said_in(chosen(), message)
}

fn said_in(column: Option<usize>, message: &str) -> String {
    let Some(column) = column else {
        return message.to_owned();
    };
    // The row with the most words of its own: "Could not write {}" would take in what is said of a single thing.
    ROWS.iter()
        .filter(|row| row[0] != "{}%")
        .filter_map(|row| Some((row, values_of(row[0], message)?)))
        .max_by_key(|(row, values)| row[0].len() - 2 * values.len())
        .map_or_else(|| message.to_owned(), |(row, values)| filled(row[column], &values))
}

/// What stands in `message` for each `{}` of `pattern`, when the rest of it is the same.
fn values_of<'a>(pattern: &str, message: &'a str) -> Option<Vec<&'a str>> {
    let mut parts = pattern.split("{}");
    let mut rest = message.strip_prefix(parts.next()?)?;
    let parts: Vec<&str> = parts.collect();
    let mut values = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        // The last piece of text ends the message; a value before it may hold the same words.
        let at = if index + 1 == parts.len() {
            rest.len().checked_sub(part.len()).filter(|at| rest.is_char_boundary(*at) && rest[*at..] == **part)?
        } else {
            rest.find(part)?
        };
        values.push(&rest[..at]);
        rest = &rest[at + part.len()..];
    }
    rest.is_empty().then_some(values)
}

/// Why something failed: in English for the log and the copied details, and as the window says it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Failure {
    pub english: String,
    pub shown: String,
}

impl Failure {
    pub fn new(message: &str) -> Self {
        Self {
            english: message.to_owned(),
            shown: said(message),
        }
    }

    pub fn of(error: &anyhow::Error) -> Self {
        Self {
            english: format!("{error:#}"),
            shown: shown_in(chosen(), error),
        }
    }
}

/// `{error:#}` with each cause in the setup's language.
fn shown_in(column: Option<usize>, error: &anyhow::Error) -> String {
    error
        .chain()
        .map(|cause| said_in(column, &cause.to_string()))
        .collect::<Vec<_>>()
        .join(": ")
}

/// Every text in every language, for the checks of the layout.
#[cfg(test)]
pub fn versions(english: &str) -> [&'static str; 1 + LANGUAGES.len()] {
    *ROWS
        .iter()
        .find(|row| row[0] == english)
        .unwrap_or_else(|| panic!("no such text: {english}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCES: &[&str] = &[
        include_str!("dialog.rs"),
        include_str!("install.rs"),
        include_str!("lib.rs"),
        include_str!("paths.rs"),
        include_str!("payload.rs"),
        include_str!("ui.rs"),
        include_str!("update_ui.rs"),
        include_str!("winsys.rs"),
        include_str!("wording.rs"),
    ];

    #[test]
    fn every_text_is_whole_in_every_language() {
        let mut seen = std::collections::BTreeSet::new();
        for row in ROWS {
            assert!(seen.insert(row[0]), "twice: {}", row[0]);
            for text in row {
                assert!(!text.trim().is_empty(), "empty: {}", row[0]);
                assert_eq!(text.trim(), *text, "{}", row[0]);
                assert_eq!(
                    text.matches("{}").count(),
                    row[0].matches("{}").count(),
                    "{text}"
                );
                assert_eq!(text.contains("gravecord-setup.exe"), row[0].contains("gravecord-setup.exe"), "{text}");
                assert_eq!(text.ends_with('\u{2026}'), row[0].ends_with('\u{2026}'), "{text}");
            }
        }
    }

    /// The English of every row is a text of the setup, so a changed text cannot leave its translations behind.
    #[test]
    fn every_text_is_one_the_setup_says() {
        // A value stands in the source under its own name.
        let plain = |text: &str| {
            let mut out = String::new();
            let mut depth = 0;
            for char in text.chars() {
                match char {
                    '{' => depth += 1,
                    '}' if depth > 0 => {
                        depth -= 1;
                        if depth == 0 {
                            out.push_str("{}");
                        }
                    }
                    char if depth == 0 => out.push(char),
                    _ => {}
                }
            }
            out
        };
        let literals: std::collections::HashSet<String> = SOURCES
            .iter()
            .flat_map(|source| source.split('"').map(plain))
            .collect();
        for row in ROWS {
            let source = row[0]
                .replace('\n', "\\n")
                .replace('\u{2026}', "\\u{2026}")
                .replace('\u{2014}', "\\u{2014}")
                .replace('\u{b7}', "\\u{b7}");
            let source = plain(&source);
            // A quoted word inside a text is cut at its quotes above.
            let found = source.split('"').all(|part| {
                literals.contains(part) || literals.contains(&format!("{part}\\"))
            });
            assert!(found, "the setup does not say {:?}", row[0]);
        }
    }

    #[test]
    fn a_language_is_found_by_its_tag() {
        assert_eq!(column("tr"), Some(1));
        assert_eq!(column("de-AT"), Some(2));
        assert_eq!(column("es-419"), column("es-ES"));
        assert_eq!(column("pt-BR"), Some(5));
        assert_eq!(column("ru-RU"), Some(6));
        for english in ["en-US", "en-GB", "ja", "zh-CN", ""] {
            assert_eq!(column(english), None, "{english}");
        }
        // As Windows numbers them: Turkish, German (Austria), Spanish (Mexico), Portuguese (Brazil), English, Japanese.
        for (id, tag) in [(0x041f, "tr"), (0x0c07, "de"), (0x080a, "es"), (0x0416, "pt"), (0x0409, "en"), (0x0411, "en")] {
            assert_eq!(language_of(id), tag, "{id:#x}");
        }
    }

    #[test]
    fn a_failure_is_shown_in_the_language_and_kept_in_english() {
        use anyhow::Context as _;
        let german = column("de");
        let error = Err::<(), _>(anyhow::anyhow!("Zugriff verweigert (os error 5)"))
            .context("Could not write C:\\a: b\\gravecord.exe")
            .unwrap_err();
        assert_eq!(
            shown_in(german, &error),
            "C:\\a: b\\gravecord.exe konnte nicht geschrieben werden: Zugriff verweigert (os error 5)"
        );
        assert_eq!(shown_in(None, &error), format!("{error:#}"));
        assert_eq!(Failure::of(&error).english, format!("{error:#}"));
        let swap = "Could not replace C:\\x\\gravecord.exe: denied. Nothing was changed; close gravecord and run setup again.";
        assert_eq!(
            said_in(german, swap),
            "C:\\x\\gravecord.exe konnte nicht ersetzt werden: denied. Es wurde nichts geändert. Schließe gravecord und starte das Setup erneut."
        );
        assert_eq!(
            said_in(german, "Could not write the Apps & features entry"),
            "Der Eintrag in \u{201e}Apps & Features\u{201c} konnte nicht geschrieben werden"
        );
        // An error of Windows has no row.
        assert_eq!(said_in(german, "The disk is full."), "The disk is full.");
        assert_eq!(said_in(german, "42%"), "42%");
    }

    #[test]
    fn values_are_taken_out_of_a_message_and_put_back() {
        assert_eq!(values_of("Remove gravecord from {}?", "Remove gravecord from C:\\a?"), Some(vec!["C:\\a"]));
        assert_eq!(values_of("Close", "Close"), Some(vec![]));
        assert_eq!(values_of("Close", "Closed"), None);
        assert_eq!(values_of("Could not write {}", "Could not read x"), None);
        assert_eq!(filled("{} von {}", &["1", "2"]), "1 von 2");
        for row in ROWS {
            let values: Vec<String> = (0..row[0].matches("{}").count()).map(|at| format!("v{at}")).collect();
            let values: Vec<&str> = values.iter().map(String::as_str).collect();
            assert_eq!(values_of(row[0], &filled(row[0], &values)).as_deref(), Some(&values[..]));
        }
    }
}
