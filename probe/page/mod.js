import { word } from "./part.js";
facts.module = word;
fetch("data.json").then(answer => answer.json()).then(data => { facts.fetched = data.word; }).catch(error => { facts.fetched = String(error); });
fetch("../secret.txt").then(answer => answer.text()).then(text => { facts.outside = "READ " + text.length; }).catch(error => { facts.outside = String(error); });
