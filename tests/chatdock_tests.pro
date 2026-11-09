QT += core gui quick quickcontrols2 testlib dbus
CONFIG += c++20 testcase
DEFINES += SRCDIR=\\\"$$PWD\\\"
TARGET = chatdock_tests
TEMPLATE = app

INCLUDEPATH += ../src

HEADERS += ../src/services.h ../src/theme.h ../src/translator.h
SOURCES += chatdock_tests.cpp ../src/services.cpp ../src/theme.cpp ../src/translator.cpp
