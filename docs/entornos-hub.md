# Entornos persistentes de NELRoot

Requiere Linux, Bash, NELRoot con `image hub-pull` y un motor de ejecución. En Debian o Ubuntu instala `sudo apt install proot bubblewrap`. Por defecto se usa PRoot. En Linux ARM64 usa PRoot 5.5.0. El paquete antiguo de Ubuntu 24.04 para ARM64 falló con señal 11. Bubblewrap es opcional. Para elegir el motor, ejecuta `NELROOT_BACKEND=bwrap nelroot-env shell trabajo` o usa `NELROOT_BACKEND=proot`. Bubblewrap requiere espacios de nombres de usuario habilitados. Ejecuta los entornos como usuario normal.

Desde la raíz de este repositorio, en la rama `hub-images-20261229`, instala el comando.

```bash
install -Dm755 scripts/nelroot-env "$HOME/.local/bin/nelroot-env"
export PATH="$HOME/.local/bin:$PATH"
nelroot-env create trabajo atdev/debian-13
nelroot-env shell trabajo
```

Dentro de la shell, prueba `echo hola > /root/prueba` y sal con `exit`. Luego comprueba desde el anfitrión que el archivo sigue ahí.

```bash
nelroot-env exec trabajo /bin/cat /root/prueba
nelroot-env list
nelroot-env shell trabajo
```

Cada nombre tiene su propio directorio en `$NELROOT_HOME/environments` (por defecto `~/.nelroot/environments`). La creación descarga la imagen nativa, comprueba el manifiesto y el archivo mediante NELRoot y guarda el sistema en `images/system`. Las sesiones posteriores usan la copia local. Dos nombres distintos usan espacio de disco por separado. No ejecutes dos gestores de paquetes simultáneamente sobre el mismo entorno.

La shell utiliza Bash si está disponible y sh en los demás casos. PRoot simula root, comparte el kernel y la red del anfitrión y permite escribir en el sistema invitado. Úsalo solo con imágenes y programas de confianza. No proporciona aislamiento de seguridad, arranque de systemd ni emulación de otra arquitectura. La política del anfitrión debe permitir ptrace. La entrada interactiva requiere un terminal para control de trabajos.

## Imágenes de Linux Containers

Las compilaciones del 28 y 29 de diciembre de 2026 se fijaron por ruta y SHA-256 en los archivos sources.tsv de GitHub Releases. El proceso comprueba la descarga original y cambia la compresión de xz a gzip. Los manifiestos del Hub registran el digest del archivo gzip y su tamaño. Las etiquetas rolling identifican instantáneas. Volver a abrir un entorno existente conserva sus archivos y paquetes.
