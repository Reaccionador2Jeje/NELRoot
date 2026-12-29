# Entornos persistentes con NELRoot

En Linux, instala el paquete DEB de la CLI con APT y PRoot. No necesitas instalar el antiguo script. Para ARM64 recomendamos PRoot 5.5.0. La versión incluida en Ubuntu 24.04 para ARM64 falló con señal 11.

Ejecuta los comandos desde tu usuario normal.

```bash
nelroot env create trabajo atdev/debian-13
nelroot env shell trabajo
```

Dentro de Debian escribe `echo hola > /root/prueba` y sal con `exit`. Comprueba los cambios desde el anfitrión.

```bash
nelroot env list
nelroot env info trabajo
nelroot env exec trabajo /bin/cat /root/prueba
nelroot env shell trabajo
```

La creación descarga una imagen de la arquitectura local y valida el manifiesto, el tamaño y el SHA-256. El Hub predeterminado es el Worker de AtDev. Puedes seleccionar otro con `--hub https://...` o `NELROOT_HUB_URL`. Usa servidores de confianza.

Cada entorno guarda una copia independiente en `~/.nelroot/environments/NOMBRE/images/system`. Puedes cambiar el directorio base con `NELROOT_HOME`. Los entornos anteriores de nelroot-env conservan su formato. Un nombre ya ocupado nunca se reemplaza. Los comandos list, info, shell y exec funcionan sin acceso al Hub.

La shell abre Bash si está instalado y sh en caso contrario. PRoot requiere ptrace y comparte el kernel y la red del anfitrión. Úsalo solo con código de confianza. No ofrece aislamiento de seguridad, emulación de otras arquitecturas ni arranque de systemd. La alternativa opcional `NELROOT_BACKEND=bwrap nelroot env shell trabajo` requiere Bubblewrap y permisos para espacios de nombres de usuario.
