"""SQLite connection and schema checks kept local to the feed service."""

import sqlite3
from pathlib import Path
from urllib.parse import quote


class SQLiteSchemaError(RuntimeError):
    """The database does not match the schema expected by the feed."""


def connect_sqlite(
    path,
    *,
    timeout_ms=5000,
    synchronous=None,
    ensure_wal=False,
    read_only=False,
    query_only=False,
    check_same_thread=True,
):
    path = Path(path).resolve()
    if read_only:
        database = f"file:{quote(str(path), safe='/')}?mode=ro"
        connection = sqlite3.connect(
            database,
            uri=True,
            timeout=max(0, timeout_ms) / 1000,
            check_same_thread=check_same_thread,
        )
    else:
        connection = sqlite3.connect(
            str(path),
            timeout=max(0, timeout_ms) / 1000,
            check_same_thread=check_same_thread,
        )

    connection.execute(f"PRAGMA busy_timeout={max(0, int(timeout_ms))}")
    connection.execute("PRAGMA foreign_keys=ON")
    if ensure_wal and not read_only:
        mode = connection.execute("PRAGMA journal_mode=WAL").fetchone()[0]
        if str(mode).lower() != "wal":
            connection.close()
            raise sqlite3.DatabaseError(f"No se pudo activar WAL (modo={mode})")
    if synchronous is not None and not read_only:
        sync = str(synchronous).upper()
        if sync not in {"OFF", "NORMAL", "FULL", "EXTRA"}:
            connection.close()
            raise ValueError(f"Modo synchronous no válido: {synchronous}")
        connection.execute(f"PRAGMA synchronous={sync}")
    if query_only:
        connection.execute("PRAGMA query_only=ON")
    return connection


def sqlite_user_tables(connection):
    return {
        row[0]
        for row in connection.execute(
            """
            SELECT name FROM sqlite_master
            WHERE type='table' AND name NOT LIKE 'sqlite_%'
            """
        )
    }


def validate_no_views_or_triggers(connection, database_name):
    rows = connection.execute(
        """
        SELECT type, name FROM sqlite_master
        WHERE type IN ('view', 'trigger') AND name NOT LIKE 'sqlite_%'
        """
    ).fetchall()
    if rows:
        raise SQLiteSchemaError(
            f"{database_name} contiene vistas o triggers no esperados: {rows!r}"
        )


def validate_quick_check(connection, database_name):
    result = connection.execute("PRAGMA quick_check").fetchone()
    if result is None or result[0] != "ok":
        raise SQLiteSchemaError(
            f"quick_check falló para {database_name}: "
            f"{None if result is None else result[0]}"
        )


def validate_table(
    connection,
    table_name,
    expected_columns,
    *,
    primary_key,
    exact_columns,
    not_null=None,
    defaults=None,
):
    # Table names come from this package's fixed schema, not request input.
    rows = connection.execute(f'PRAGMA table_info("{table_name}")').fetchall()
    actual = {row[1]: row for row in rows}
    expected = set(expected_columns)
    if exact_columns and set(actual) != expected:
        raise SQLiteSchemaError(
            f"Columnas incompatibles en {table_name}: "
            f"se esperaban {sorted(expected)!r}, hay {sorted(actual)!r}"
        )
    if not expected.issubset(actual):
        raise SQLiteSchemaError(f"Faltan columnas en {table_name}")

    for column, expected_type in expected_columns.items():
        actual_type = str(actual[column][2] or "").upper()
        if actual_type != expected_type.upper():
            raise SQLiteSchemaError(
                f"Tipo incompatible en {table_name}.{column}: {actual_type}"
            )

    actual_primary_key = tuple(
        name
        for _, name in sorted(
            (row[5], row[1]) for row in rows if int(row[5]) > 0
        )
    )
    if actual_primary_key != tuple(primary_key):
        raise SQLiteSchemaError(
            f"Clave primaria incompatible en {table_name}: "
            f"{actual_primary_key!r}"
        )

    for column, required in (not_null or {}).items():
        if bool(actual[column][3]) != bool(required):
            raise SQLiteSchemaError(
                f"Restricción NOT NULL incompatible en {table_name}.{column}"
            )

    for column, expected_default in (defaults or {}).items():
        actual_default = actual[column][4]
        if actual_default is None or str(actual_default).strip() != expected_default:
            raise SQLiteSchemaError(
                f"Valor por defecto incompatible en {table_name}.{column}: "
                f"{actual_default!r}"
            )


def validate_index(connection, table_name, index_name, expected_columns):
    rows = connection.execute(f'PRAGMA index_list("{table_name}")').fetchall()
    index = next((row for row in rows if row[1] == index_name), None)
    if index is None:
        raise SQLiteSchemaError(f"Falta el índice {index_name}")
    if len(index) > 4 and bool(index[4]):
        raise SQLiteSchemaError(f"El índice {index_name} no puede ser parcial")
    actual_columns = tuple(
        row[2]
        for row in connection.execute(f'PRAGMA index_info("{index_name}")')
    )
    if actual_columns != tuple(expected_columns):
        raise SQLiteSchemaError(
            f"Columnas incompatibles en el índice {index_name}: "
            f"{actual_columns!r}"
        )


def validate_index_set(connection, table_name, expected_indexes):
    rows = connection.execute(f'PRAGMA index_list("{table_name}")').fetchall()
    actual = {
        row[1]
        for row in rows
        if row[3] not in ("pk", "u") and not row[1].startswith("sqlite_autoindex_")
    }
    if actual != set(expected_indexes):
        raise SQLiteSchemaError(
            f"Índices inesperados en {table_name}: "
            f"se esperaban {sorted(expected_indexes)!r}, hay {sorted(actual)!r}"
        )
