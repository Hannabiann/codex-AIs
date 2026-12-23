# Файлы выпуска 0.54

На [странице выпуска](https://github.com/Hannabiann/codex-AIs/releases/tag/v0.54) доступны четыре файла.

| Файл | Содержимое |
|---|---|
| [codex-AIs.exe](https://github.com/Hannabiann/codex-AIs/releases/download/v0.54/codex-AIs.exe) | Сервер для Windows x64 |
| [codex-AIs-0.54-windows-x86_64.zip](https://github.com/Hannabiann/codex-AIs/releases/download/v0.54/codex-AIs-0.54-windows-x86_64.zip) | Тот же EXE, документация, изображения и лицензии |
| [codex-AIs-0.54-git.zip](https://github.com/Hannabiann/codex-AIs/releases/download/v0.54/codex-AIs-0.54-git.zip) | Исходники из коммита с тегом `v0.54` |
| [SHA256SUMS](https://github.com/Hannabiann/codex-AIs/releases/download/v0.54/SHA256SUMS) | Контрольные суммы EXE и двух архивов |

## Проверка файла

Поместите скачанный файл и `SHA256SUMS` из раздела Assets в один каталог. Откройте этот каталог в PowerShell и выполните команду.

```powershell
Get-FileHash -LiteralPath .\codex-AIs.exe -Algorithm SHA256
```

Сравните значение `Hash` со строкой `codex-AIs.exe` в `SHA256SUMS`. Регистр букв не важен. Для проверки ZIP укажите его имя в команде и сравните результат со строкой этого архива. Файл `SHA256SUMS` внутри архива исходников относится к файлам исходного дерева.

## Переход на новую версию

1. Остановите предыдущий сервер и дождитесь завершения процесса. Сохраните резервную копию базы и настроек.
2. Поместите `codex-AIs.exe` рядом с `config.db4` в корне копии базы. Запустите EXE без аргументов.
3. Перед использованием на рабочих данных проверьте выборки и отчёты. По умолчанию действует [режим SQL «Как в kodweb»](BUILD_AND_RUN.md#режим-sql-в-054). Выбор «Точные вычисления» вступает в силу после перезапуска.

[Запуск, остановка и сборка](BUILD_AND_RUN.md) · [Изменения](../CHANGELOG.md) · [Методика проверки 0.54](KS_0.54.md)
