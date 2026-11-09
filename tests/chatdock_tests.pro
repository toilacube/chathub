QT += core gui quick quickcontrols2 testlib dbus webenginequick
CONFIG += c++20 testcase
DEFINES += SRCDIR=\\\"$$PWD\\\"
TARGET = chatdock_tests
TEMPLATE = app

INCLUDEPATH += ../src

HEADERS += ../src/googlesignin.h ../src/services.h ../src/theme.h ../src/translator.h
SOURCES += chatdock_tests.cpp ../src/googlesignin.cpp ../src/services.cpp ../src/theme.cpp ../src/translator.cpp
