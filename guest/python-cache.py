"""Precompile the standard library used by common offline Python tools."""
import compileall
import pathlib
import py_compile
import sys
import unittest


def prepare(directory):
    lib = pathlib.Path("/usr/lib/python%d.%d" % sys.version_info[:2])
    paths = {pathlib.Path(module.__file__) for module in tuple(sys.modules.values())
             if getattr(module, "__file__", None)}
    for path in sorted(paths):
        if path.suffix != ".py" or not path.is_relative_to(lib):
            continue
        source = directory / path.relative_to(lib)
        if source.is_file():
            py_compile.compile(str(source), dfile=str(path), doraise=True,
                               invalidation_mode=py_compile.PycInvalidationMode.UNCHECKED_HASH)


if __name__ == "__main__":
    prepare(pathlib.Path(sys.argv[1]))
