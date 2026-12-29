# Entornos persistentes nativos

En Linux instala el DEB de tu arquitectura con APT. Ejecuta NELRoot como usuario normal. Conserva los entornos creados con versiones anteriores y no requiere PRoot ni Bubblewrap.

```bash
nelroot env create trabajo atdev/debian-13
nelroot env shell trabajo
```

En la shell escribe `echo hola > /root/prueba` y sal con `exit`. Comprueba desde el anfitrión:

```bash
nelroot env list
nelroot env info trabajo
nelroot env exec trabajo /bin/cat /root/prueba
nelroot env shell trabajo
```

El directorio predeterminado es `~/.nelroot/environments/NOMBRE/images/system`. Se respetan NELROOT_HOME y NELROOT_HUB_URL. Los cambios en el sistema, incluido /tmp, persisten. /proc y /dev son montajes privados de cada sesión. Se asegura que el propietario pueda escribir en /root. El comando run-rootless mantiene su raíz de solo lectura.

El motor requiere Linux con espacios de nombres de usuario, montaje, procesos y red, pivot_root y close_range con CLOEXEC. Si AppArmor restringe los espacios de usuario en Ubuntu, el paquete incluye un perfil para /usr/bin/nelroot. El administrador puede revisar el archivo y habilitarlo solo para este ejecutable con AppArmor 4:

```bash
sudo install -m 644 /usr/share/doc/nelroot/nelroot.apparmor /etc/apparmor.d/nelroot
sudo apparmor_parser -r /etc/apparmor.d/nelroot
```

Solo se mapea el usuario actual. No hay arranque de systemd, emulación entre arquitecturas ni compatibilidad con Android. Algunos gestores de paquetes necesitan varios UID, privilegios o límites mayores. La red es privada por defecto. `NELROOT_ENV_NETWORK=host nelroot env shell trabajo` comparte la red del anfitrión y permite acceso a servicios locales. El DNS depende de la configuración del invitado. Usa solo imágenes de confianza. La shell no constituye una barrera para ejecutar código hostil.
