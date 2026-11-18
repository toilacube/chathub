QT += core gui quick quickcontrols2 testlib dbus webenginequick waylandcompositor
CONFIG += c++20 testcase
DEFINES += SRCDIR=\\\"$$PWD\\\"
TARGET = chathub_tests
TEMPLATE = app

INCLUDEPATH += ../src

HEADERS += ../src/googlesignin.h ../src/nativehost.h ../src/services.h ../src/theme.h ../src/translator.h
SOURCES += chathub_tests.cpp ../src/googlesignin.cpp ../src/nativehost.cpp ../src/services.cpp ../src/theme.cpp ../src/translator.cpp
